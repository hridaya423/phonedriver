use std::collections::{HashMap, HashSet};

use crate::element::{Element, ElementState, Ref, Role};
use crate::render::{
    Plan, Rendered, list_size, quote, shown_hint, shown_value, state_words, unlabeled_hint,
};

/// Above this share of changed refs the agent is on a new screen and gets a full snapshot.
const NEW_SCREEN_SHARE: f32 = 0.6;

/// A screen that came back is told as a diff against the one it replaced when at most this share of its lines differ.
const BACK_SHARE: f32 = 0.25;

/// A screen the agent left is remembered, and told as back, for this many calls.
pub const BACK_CALLS: u32 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Label,
    Value,
    Hint,
    State,
    Covered,
    /// How large a list says it is.
    Rows,
    /// The element's place among its siblings: `to` is `before @e6`, `last`, or `reordered` for a parent whose
    /// children moved in more places than are worth listing.
    Order,
}

/// One difference between two observations. `from` and `to` are already rendered and masked.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Added(Ref),
    Removed(Ref),
    /// The screen the agent was shown before the one it was last shown is on screen again.
    Uncovered,
    /// A screen the agent was shown `calls` calls ago, other than the one before the last, is on screen again.
    Back {
        calls: u32,
        title: String,
    },
    /// The keyboard came up (`true`) or went away. Its own element is never listed: the header says it is shown.
    Keyboard(bool),
    Changed {
        r#ref: Ref,
        field: Field,
        from: String,
        to: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum DiffOrFull {
    Diff(Vec<Change>),
    Full,
}

fn is_secure(e: &Element) -> bool {
    e.role == Role::SecureField || e.state.contains(ElementState::PASSWORD)
}

fn words(e: &Element) -> String {
    let w = state_words(e);
    if w.is_empty() {
        "(none)".into()
    } else {
        w.join(" ")
    }
}

fn covered(word: Option<&str>) -> String {
    word.unwrap_or("(none)").into()
}

fn size(e: &Element) -> String {
    list_size(e).unwrap_or_else(|| "(none)".into())
}

/// A screen that is back is compared with how the agent saw it calls ago, not with the field the call just wrote, so
/// nothing is left out of it as an echo.
fn is_back(changes: &[Change]) -> bool {
    matches!(changes.first(), Some(Change::Back { .. }))
}

/// Leaves out what a verified `type` into `target` already says (decision D87): the field taking focus, a secure
/// field's text changing, and, after a replace (`replaced`), its new text, which is the text the reply names. A new
/// label stays: on iOS a field's name can change when it takes text.
pub fn drop_echo(changes: &mut Vec<Change>, next: &Rendered, target: Ref, replaced: bool) {
    if is_back(changes) {
        return;
    }
    let secure = next
        .index_of(target)
        .is_some_and(|i| is_secure(&next.elements[i]));
    let words = |s: &str| -> Vec<String> {
        s.split(' ')
            .filter(|w| *w != "(none)" && *w != "focused")
            .map(str::to_string)
            .collect()
    };
    changes.retain(|c| match c {
        Change::Changed {
            r#ref,
            field: Field::State,
            from,
            to,
        } if *r#ref == target => {
            !(to.split(' ').any(|w| w == "focused") && words(from) == words(to))
        }
        Change::Changed {
            r#ref,
            field: Field::Value,
            ..
        } if *r#ref == target => !secure && !replaced,
        _ => true,
    });
}

/// Leaves out the changes of state and value of the fields a `set` read back itself (decision D147): its reply says
/// what each field shows, so the diff does not say it again. Anything else that changed stays.
pub fn drop_set(changes: &mut Vec<Change>, fields: &[Ref]) {
    if is_back(changes) {
        return;
    }
    changes.retain(|c| {
        !matches!(c, Change::Changed { r#ref, field: Field::State | Field::Value, .. } if fields.contains(r#ref))
    });
}

fn opt(s: Option<String>) -> String {
    s.map_or_else(|| "(none)".into(), |s| quote(&s))
}

/// `diff`, except that when `next` is a new screen but is almost `below`, the screen `prev` had replaced (a dialog or a
/// menu closed), the answer is a diff against `below` that says so.
pub fn diff_below(prev: &Rendered, next: &Rendered, below: Option<&Rendered>) -> DiffOrFull {
    let plain = diff(prev, next);
    let (DiffOrFull::Full, Some(below)) = (&plain, below) else {
        return plain;
    };
    match diff(below, next) {
        DiffOrFull::Diff(changes)
            if changes.len() as f32 <= next.elements.len() as f32 * BACK_SHARE =>
        {
            let mut all = vec![Change::Uncovered];
            all.extend(changes);
            DiffOrFull::Diff(all)
        }
        _ => plain,
    }
}

/// The screen among `shown` (each with how many calls ago the agent saw it) that `next` almost is: the same app, at
/// most 2 to `BACK_CALLS` calls ago, and at most `BACK_SHARE` of `next`'s lines differ. The one with the fewest
/// differences wins, the newest of equals. Its position in `shown` and the reply: a diff that starts with the `Back`
/// line. Refs are session-stable, so every line of the diff names the element the agent saw under that ref.
pub fn back_to(next: &Rendered, shown: &[(u32, &Rendered)]) -> Option<(usize, DiffOrFull)> {
    let limit = next.elements.len() as f32 * BACK_SHARE;
    let app = |r: &Rendered| r.header.app.as_ref().map(|a| a.id.clone());
    let (at, calls, mut changes) = shown
        .iter()
        .enumerate()
        .filter(|(_, (calls, s))| (2..=BACK_CALLS).contains(calls) && app(s) == app(next))
        .filter_map(|(at, (calls, s))| match diff(s, next) {
            DiffOrFull::Diff(c) if c.len() as f32 <= limit => Some((at, *calls, c)),
            _ => None,
        })
        .min_by_key(|(_, calls, c)| (c.len(), *calls))?;
    changes.insert(
        0,
        Change::Back {
            calls,
            title: title(next),
        },
    );
    Some((at, DiffOrFull::Diff(changes)))
}

/// What a screen is called when the agent is told it is back: its first heading, else its first labeled text.
fn title(r: &Rendered) -> String {
    let named = |role: Role| {
        r.elements
            .iter()
            .filter(|e| e.role == role && r.listed(e))
            .find_map(|e| e.label.as_deref().filter(|l| !l.trim().is_empty()))
    };
    named(Role::Heading)
        .or_else(|| named(Role::Text))
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .map(|l| match l.char_indices().nth(40) {
            Some((i, _)) => format!("{}…", &l[..i]),
            None => l,
        })
        .unwrap_or_default()
}

/// A screen that became cut, or whole again, is told in full: only a full snapshot prints the line that says so.
pub fn diff(prev: &Rendered, next: &Rendered) -> DiffOrFull {
    if prev.header.cut != next.header.cut {
        return DiffOrFull::Full;
    }
    if prev == next {
        return DiffOrFull::Diff(Vec::new());
    }
    let was = |e: &&Element| prev.listed(e);
    let listed = |e: &&Element| next.listed(e);
    let before: HashMap<Ref, &Element> = prev
        .elements
        .iter()
        .filter(was)
        .map(|e| (e.r#ref, e))
        .collect();
    let after: HashMap<Ref, &Element> = next
        .elements
        .iter()
        .filter(listed)
        .map(|e| (e.r#ref, e))
        .collect();
    let removed: Vec<Ref> = prev
        .elements
        .iter()
        .filter(was)
        .map(|e| e.r#ref)
        .filter(|r| !after.contains_key(r))
        .collect();
    let added = next
        .elements
        .iter()
        .filter(listed)
        .filter(|e| !before.contains_key(&e.r#ref))
        .count();
    let union = before.len() + added;
    if union > 0 && (removed.len() + added) as f32 / union as f32 > NEW_SCREEN_SHARE {
        return DiffOrFull::Full;
    }

    let focused = |e: &Element| e.state.contains(ElementState::FOCUSED) && e.role.is_text_entry();
    let focus_moved = next
        .elements
        .iter()
        .any(|e| focused(e) && !before.get(&e.r#ref).is_some_and(|old| focused(old)));
    let mut changes: Vec<Change> = removed.into_iter().map(Change::Removed).collect();
    for e in next.elements.iter().filter(listed) {
        let r = e.r#ref;
        let Some(old) = before.get(&r) else {
            changes.push(Change::Added(r));
            continue;
        };
        let before_cover = prev.cover_word(old);
        let after_cover = next.cover_word(e);
        if *old == e {
            if before_cover != after_cover {
                changes.push(Change::Changed {
                    r#ref: r,
                    field: Field::Covered,
                    from: covered(before_cover),
                    to: covered(after_cover),
                });
            }
            continue;
        }
        let was = if focus_moved && focused(old) && !focused(e) {
            let mut unfocused = (*old).clone();
            unfocused.state.remove(ElementState::FOCUSED);
            words(&unfocused)
        } else {
            words(old)
        };
        let value = if is_secure(e) {
            let changed = old.value != e.value;
            let mask = |on: bool| if on { "•••" } else { "" }.to_string();
            (mask(false), mask(changed))
        } else {
            (opt(shown_value(old)), opt(shown_value(e)))
        };
        let fields = [
            (Field::Label, opt(old.label.clone()), opt(e.label.clone())),
            (Field::Value, value.0, value.1),
            (Field::Hint, opt(shown_hint(old)), opt(shown_hint(e))),
            (Field::State, was, words(e)),
            (Field::Covered, covered(before_cover), covered(after_cover)),
            (Field::Rows, size(old), size(e)),
        ];
        for (field, from, to) in fields {
            if from != to {
                changes.push(Change::Changed {
                    r#ref: r,
                    field,
                    from,
                    to,
                });
            }
        }
    }
    let moved = moves(prev, next, &changes);
    changes.extend(moved);
    let shown = next.header.keyboard.is_some();
    if prev.header.keyboard.is_some() != shown {
        changes.push(Change::Keyboard(shown));
    }
    DiffOrFull::Diff(changes)
}

const MOVES_LISTED: usize = 3;

/// Children that kept their parent and changed their order. Messages pinned a conversation by moving its row to the
/// top: no label or state changed, the reply listed nothing about the row, and the agent took a snapshot to look.
/// When either of two rows could be called the one that moved, it is the one that also changed (the pinned row was
/// the selected one).
fn moves(prev: &Rendered, next: &Rendered, changes: &[Change]) -> Vec<Change> {
    let parents: HashMap<_, _> = prev
        .elements
        .iter()
        .filter(|p| p.children.len() >= 2)
        .map(|p| (p.r#ref, p))
        .collect();
    let changed: HashSet<_> = changes
        .iter()
        .filter_map(|c| match c {
            Change::Changed { r#ref, .. } => Some(*r#ref),
            _ => None,
        })
        .collect();
    let mut out = Vec::new();
    for (index, parent) in next.elements.iter().enumerate() {
        if parent.children.len() < 2 {
            continue;
        }
        let Some(old) = parents.get(&parent.r#ref) else {
            continue;
        };
        let now = parent.children.iter().map(|&i| next.elements[i].r#ref);
        let was = old.children.iter().map(|&i| prev.elements[i].r#ref);
        if now.clone().eq(was.clone()) {
            continue;
        }
        let positions: HashMap<_, _> = was.enumerate().map(|(i, r)| (r, i)).collect();
        let kept: Vec<_> = now
            .enumerate()
            .filter_map(|(i, r)| Some((i, *positions.get(&r)?, r)))
            .collect();
        if kept.is_sorted_by_key(|&(_, old, _)| old) {
            continue;
        }
        let weight: Vec<usize> = kept
            .iter()
            .map(|(_, _, r)| if changed.contains(r) { 1000 } else { 1001 })
            .collect();
        let mut run = weight.clone();
        let mut from = vec![usize::MAX; kept.len()];
        for i in 0..kept.len() {
            for j in i.saturating_sub(MOVES_LISTED + 1)..i {
                if kept[j].1 < kept[i].1 && run[j] + weight[i] > run[i] {
                    run[i] = run[j] + weight[i];
                    from[i] = j;
                }
            }
        }
        let mut stayed = vec![false; kept.len()];
        let mut at = (0..kept.len()).max_by_key(|&i| (run[i], i)).unwrap_or(0);
        while at != usize::MAX {
            stayed[at] = true;
            at = from[at];
        }
        let moved: Vec<_> = kept
            .iter()
            .zip(&stayed)
            .filter(|(_, s)| !**s)
            .map(|(&(place, _, r), _)| (place, r))
            .collect();
        if moved.len() > MOVES_LISTED {
            out.push(Change::Changed {
                r#ref: parent.r#ref,
                field: Field::Order,
                from: String::new(),
                to: "reordered".into(),
            });
            continue;
        }
        for (place, r) in moved {
            let following = parent.children.get(place + 1).and_then(|&start| {
                (start..next.elements.len())
                    .take_while(|&i| next.ancestors(i).any(|a| a == index))
                    .map(|i| &next.elements[i])
                    .find(|e| next.listed(e))
            });
            out.push(Change::Changed {
                r#ref: r,
                field: Field::Order,
                from: String::new(),
                to: following.map_or_else(|| "last".into(), |e| format!("before @{}", e.r#ref)),
            });
        }
    }
    out
}

impl DiffOrFull {
    /// `+`, `-`, `~` lines; consecutive removals share one line. Empty for `Full` and for no change.
    pub fn text(&self, next: &Rendered) -> String {
        let DiffOrFull::Diff(changes) = self else {
            return String::new();
        };
        if changes.is_empty() {
            return String::new();
        }
        let mut lines: Vec<String> = Vec::new();
        let mut removing = false;
        let mut covering: Vec<(&str, &str, Vec<Ref>)> = Vec::new();
        let mut fields: HashMap<Ref, usize> = HashMap::new();
        for c in changes {
            if let Change::Changed { r#ref, field, .. } = c
                && !matches!(field, Field::Covered | Field::Order)
            {
                *fields.entry(*r#ref).or_default() += 1;
            }
        }
        let mut told = HashSet::new();
        let mut added = vec![false; next.elements.len()];
        for c in changes {
            if let Change::Added(r) = c
                && let Some(i) = next.index_of(*r)
            {
                added[i] = true;
            }
        }
        let plan = next.inline_plan(&added);
        let mut bare = 0;
        for c in changes {
            match c {
                Change::Removed(r) => {
                    match lines.last_mut() {
                        Some(last) if removing => last.push_str(&format!(" @{r}")),
                        _ => lines.push(format!("- @{r}")),
                    }
                    removing = true;
                    continue;
                }
                Change::Keyboard(_) => {}
                Change::Uncovered => lines.push(
                    if changes.len() == 1 {
                        "the screen before the last one is back, unchanged"
                    } else {
                        "the screen before the last one is back, except:"
                    }
                    .into(),
                ),
                Change::Back { calls, title } => {
                    let name = if title.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", quote(title))
                    };
                    lines.push(format!(
                        "screen from {calls} calls ago{name} is back{}",
                        if changes.len() == 1 {
                            ", unchanged"
                        } else {
                            ", except:"
                        }
                    ));
                }
                Change::Added(r) => {
                    if let Some(i) = next.index_of(*r) {
                        if next.is_unlabeled(i) && next.shown_id(&next.elements[i]).is_none() {
                            bare += 1;
                        }
                        match &plan[i] {
                            Plan::Own => lines.push(format!("+ {}", next.line(&next.elements[i]))),
                            Plan::Line(l) => lines.push(format!("+ {l}")),
                            Plan::Skip => {}
                        }
                    }
                }
                Change::Changed {
                    r#ref,
                    field,
                    from,
                    to,
                } => {
                    let Some(e) = next.index_of(*r#ref).map(|i| &next.elements[i]) else {
                        continue;
                    };
                    if *field == Field::Covered {
                        match covering.iter_mut().find(|(f, t, _)| f == from && t == to) {
                            Some((_, _, refs)) => refs.push(*r#ref),
                            None => covering.push((from, to, vec![*r#ref])),
                        }
                        continue;
                    }
                    if *field == Field::Order {
                        if !next.listed(e) {
                            lines.push("rows reordered".into());
                            removing = false;
                            continue;
                        }
                        let name = e.label.as_deref().map(quote).unwrap_or_default();
                        let verb = if to == "reordered" { "" } else { "moved " };
                        let head = format!("~ @{} {} {name}", r#ref, e.role.name());
                        lines.push(format!("{} {verb}{to}", head.trim_end()));
                        removing = false;
                        continue;
                    }
                    if fields.get(r#ref).is_some_and(|n| *n > 1) && !is_secure(e) {
                        if told.insert(*r#ref) {
                            lines.push(format!("~ {}", next.line(e).trim_start()));
                        }
                        removing = false;
                        continue;
                    }
                    let head = format!("~ @{} {}", r#ref, e.role.name());
                    lines.push(match field {
                        Field::Value if is_secure(e) => {
                            format!("~ @{} secure field changed", r#ref)
                        }
                        Field::Label => format!("{head} {from} → {to}"),
                        _ => match &e.label {
                            Some(l) if *field == Field::Value && *from == quote(l) => {
                                format!("{head} {from} → {to}")
                            }
                            Some(l) => format!("{head} {} {from} → {to}", quote(l)),
                            None => format!("{head} {from} → {to}"),
                        },
                    });
                }
            }
            removing = false;
        }
        let keyboard = changes.iter().find_map(|c| match c {
            Change::Keyboard(shown) => Some(*shown),
            _ => None,
        });
        let at = |refs: &[Ref]| {
            refs.iter()
                .map(|r| format!("@{r}"))
                .collect::<Vec<_>>()
                .join(" ")
        };
        match keyboard {
            Some(false) => lines.push("keyboard hidden".into()),
            Some(true) => {
                let over = covering
                    .iter()
                    .find(|(f, t, _)| *f == "(none)" && *t == "under-keyboard")
                    .map(|(_, _, refs)| refs.as_slice())
                    .unwrap_or_default();
                lines.push(if over.is_empty() {
                    "keyboard shown".into()
                } else {
                    format!("keyboard shown over {}", at(over))
                });
            }
            None => {}
        }
        for (from, to, refs) in covering {
            if keyboard == Some(false)
                || (keyboard == Some(true) && from == "(none)" && to == "under-keyboard")
            {
                continue;
            }
            lines.push(format!("~ {} {from} → {to}", at(&refs)));
        }
        if bare > 0 {
            lines.push(unlabeled_hint(bare, "new control"));
        }
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::{Rect, Scale};
    use crate::prune::prune;
    use crate::raw::RawTree;
    use crate::refs::RefTable;
    use crate::render::{Filters, Header, Rendered};

    fn screen(table: &mut RefTable, nodes: &[String]) -> Rendered {
        let json = format!(
            r#"{{"windows":[{{"id":1,"type":"application","bounds":[0,0,400,2000]}}],"nodes":[{}]}}"#,
            nodes.join(",")
        );
        let tree = RawTree::from_android_json(&json, Scale { density: 1.0 }).unwrap();
        let pruned = prune(&tree);
        let refs = table.assign(&tree, &pruned);
        Rendered::build(pruned, &refs, Header::default())
    }

    fn node(slot: usize, id: &str, cls: &str, extra: &str) -> String {
        let y = slot * 60;
        format!(
            r#"{{"p":-1,"w":1,"cls":"{cls}","b":[0,{y},400,{}],"n":"{id}",{extra}}}"#,
            y + 50
        )
    }

    fn buttons(labels: &[&str]) -> Vec<String> {
        labels
            .iter()
            .enumerate()
            .map(|(i, l)| {
                node(
                    10 + i,
                    l,
                    "android.widget.Button",
                    &format!(r#""text":"{l}","f":"vVe","a":["tap"]"#),
                )
            })
            .collect()
    }

    #[test]
    fn an_element_that_changes_in_several_ways_is_one_line_with_what_it_shows_now() {
        let mut t = RefTable::default();
        let cell = |text: &str, hint: &str| {
            node(
                1,
                "cell",
                "android.widget.Button",
                &format!(r#""text":"{text}","hint":"{hint}","f":"vVe","a":["tap"]"#),
            )
        };
        let long = "Manage your overall setup and preferences";
        let a = screen(&mut t, &[cell("General", long)]);
        let b = screen(&mut t, &[cell(long, "")]);
        assert_eq!(diff(&a, &b).text(&b), format!("~ @e1 button \"{long}\""));
        let list = |rows: u32| {
            let mut nodes = vec![node(
                0,
                "list",
                "androidx.recyclerview.widget.RecyclerView",
                &format!(r#""f":"vVe","a":["scroll_fwd"],"coll":{{"rows":{rows},"cols":1}}"#),
            )];
            nodes.extend(buttons(&TEN));
            nodes
        };
        let (a, b) = (screen(&mut t, &list(12)), screen(&mut t, &list(13)));
        assert_eq!(diff(&a, &b).text(&b), "~ @e2 list 12 rows → 13 rows");
    }

    #[test]
    fn navigation_returns_full_and_a_closed_dialog_is_the_screen_before_it_back() {
        let mut t = RefTable::default();
        let a = screen(
            &mut t,
            &buttons(&["A", "B", "C", "D", "E", "F", "G", "H", "I", "J"]),
        );
        let b = screen(
            &mut t,
            &buttons(&["A", "B", "C", "P", "Q", "R", "S", "T", "U", "V"]),
        );
        assert_eq!(diff(&a, &b), DiffOrFull::Full);
        let dialog = screen(&mut t, &buttons(&["OK", "Cancel"]));
        let back = screen(&mut t, &buttons(&TEN));
        assert_eq!(diff(&dialog, &back), DiffOrFull::Full);
        assert_eq!(
            diff_below(&dialog, &back, Some(&a)).text(&back),
            "the screen before the last one is back, unchanged"
        );
    }

    #[test]
    fn an_edit_shows_old_and_new_but_a_secure_field_only_that_it_changed() {
        let mut t = RefTable::default();
        let field = |text: &str| {
            node(
                1,
                "field",
                "android.widget.EditText",
                &format!(r#""desc":"Password","text":"{text}","f":"vVeEP","a":["set_text"]"#),
            )
        };
        let a = screen(&mut t, &[field("hunter")]);
        let b = screen(&mut t, &[field("hunter2")]);
        let d = diff(&a, &b);
        assert_eq!(d.text(&b), "~ @e1 secure field changed");
        assert!(!format!("{d:?}").contains("hunter"));
        let mut t = RefTable::default();
        let name = |text: &str| {
            node(
                1,
                "name",
                "android.widget.EditText",
                &format!(
                    r#""desc":"Search Wikipedia","text":"{text}","f":"vVeE","a":["set_text"]"#
                ),
            )
        };
        let (bo, bob, own) = (
            screen(&mut t, &[name("Bo")]),
            screen(&mut t, &[name("Bob")]),
            screen(&mut t, &[name("Search Wikipedia")]),
        );
        assert_eq!(
            diff(&bo, &bob).text(&bob),
            "~ @e1 textbox \"Search Wikipedia\" \"Bo\" → \"Bob\""
        );
        assert_eq!(
            diff(&own, &bob).text(&bob),
            "~ @e1 textbox \"Search Wikipedia\" → \"Bob\""
        );
    }

    #[test]
    fn a_row_that_moved_in_its_list_is_told_with_its_new_place() {
        let mut t = RefTable::default();
        let list = |rows: &[&str]| {
            let mut nodes = vec![
                r#"{"p":-1,"w":1,"cls":"androidx.recyclerview.widget.RecyclerView","desc":"Chats","b":[0,0,400,900],"n":"list","f":"vVe"}"#.to_string(),
            ];
            for (i, row) in rows.iter().enumerate() {
                let y = 100 + i * 60;
                let (name, flags) = match row.strip_suffix('*') {
                    Some(name) => (name, "vVes"),
                    None => (*row, "vVe"),
                };
                nodes.push(format!(
                    r#"{{"p":0,"w":1,"cls":"android.widget.Button","text":"{name}","b":[0,{y},400,{}],"n":"{name}","f":"{flags}","a":["tap"]}}"#,
                    y + 50
                ));
            }
            nodes
        };
        let a = screen(&mut t, &list(&["Carol", "Bob*", "Alice", "Dan"]));
        let b = screen(&mut t, &list(&["Bob", "Carol", "Alice", "Dan"]));
        assert_eq!(
            diff(&a, &b).text(&b),
            "~ @e3 button \"Bob\" selected → (none)\n~ @e3 button \"Bob\" moved before @e2"
        );
        let a = screen(&mut t, &list(&["Bob", "Carol*", "Alice", "Dan"]));
        let b = screen(&mut t, &list(&["Carol", "Bob", "Alice", "Dan"]));
        assert_eq!(
            diff(&a, &b).text(&b),
            "~ @e2 button \"Carol\" selected → (none)\n~ @e2 button \"Carol\" moved before @e3"
        );
        let e = screen(
            &mut t,
            &list(&["Carol", "Bob", "Alice", "Dan", "Eve", "Fay"]),
        );
        let f = screen(
            &mut t,
            &list(&["Fay", "Eve", "Dan", "Alice", "Bob", "Carol"]),
        );
        assert_eq!(diff(&e, &f).text(&f), "~ @e1 list \"Chats\" reordered");
        let d = screen(&mut t, &list(&["Carol", "Alice", "Dan"]));
        assert_eq!(diff(&b, &d).text(&d), "- @e3");
        let mut t = RefTable::default();
        let rows: Vec<String> = (b'A'..=b'T').map(|c| (c as char).to_string()).collect();
        let all: Vec<&str> = rows.iter().map(String::as_str).collect();
        let (full, rest) = (
            screen(&mut t, &list(&all)),
            screen(&mut t, &list(&all[5..])),
        );
        assert_eq!(diff(&full, &rest).text(&rest), "- @e2 @e3 @e4 @e5 @e6");
    }

    const TEN: [&str; 10] = ["A", "B", "C", "D", "E", "F", "G", "H", "I", "J"];

    fn titled(t: &mut RefTable, title: &str, labels: &[&str]) -> Rendered {
        let mut nodes = vec![node(
            0,
            "title",
            "android.widget.TextView",
            &format!(r#""text":"{title}","f":"vVe""#),
        )];
        nodes.extend(buttons(labels));
        screen(t, &nodes)
    }

    #[test]
    fn a_screen_from_several_calls_ago_is_told_by_what_differs_and_named_by_its_title() {
        let mut t = RefTable::default();
        let list = titled(&mut t, "Alarms", &TEN);
        let detail = titled(&mut t, "Edit alarm", &["Save", "Delete"]);
        let mut later = TEN;
        later[9] = "K";
        let back = titled(&mut t, "Alarms", &later);
        let (at, reply) = back_to(&back, &[(3, &list), (2, &detail)]).unwrap();
        assert_eq!(at, 0);
        assert_eq!(
            reply.text(&back),
            "screen from 3 calls ago (\"Alarms\") is back, except:\n- @e11\n+ @e14 button \"K\""
        );
        let same = titled(&mut t, "Alarms", &later);
        assert_eq!(
            back_to(&same, &[(4, &back)]).unwrap().1.text(&same),
            "screen from 4 calls ago (\"Alarms\") is back, unchanged"
        );
        let mut elsewhere = titled(&mut t, "Alarms", &later);
        elsewhere.header.app = Some(crate::render::AppLine {
            id: "com.other".into(),
            name: None,
        });
        assert!(back_to(&elsewhere, &[(4, &back)]).is_none());
    }

    #[test]
    fn a_verified_type_does_not_repeat_its_field_taking_focus_or_a_secure_field_changing() {
        let mut t = RefTable::default();
        let field = |id: &str, slot: usize, text: &str, f: &str| {
            node(
                slot,
                id,
                "android.widget.EditText",
                &format!(r#""text":"{text}","f":"{f}","a":["tap","set_text"]"#),
            )
        };
        let before = screen(
            &mut t,
            &[field("email", 1, "", "vVeE"), field("pw", 2, "", "vVeEP")],
        );
        let typed = screen(
            &mut t,
            &[
                field("email", 1, "gary@example.com", "vVeEF"),
                field("pw", 2, "", "vVeEP"),
            ],
        );
        let DiffOrFull::Diff(changes) = diff(&before, &typed) else {
            panic!("a new screen")
        };
        let echoed = |replaced| {
            let mut c = changes.clone();
            drop_echo(&mut c, &typed, Ref(1), replaced);
            DiffOrFull::Diff(c).text(&typed)
        };
        assert_eq!(echoed(true), "");
        assert_eq!(echoed(false), "~ @e1 textbox (none) → \"gary@example.com\"");
        let secret = screen(
            &mut t,
            &[
                field("email", 1, "gary@example.com", "vVeE"),
                field("pw", 2, "secret1", "vVeEPF"),
            ],
        );
        let DiffOrFull::Diff(mut changes) = diff(&typed, &secret) else {
            panic!("a new screen")
        };
        drop_echo(&mut changes, &secret, Ref(2), false);
        assert_eq!(DiffOrFull::Diff(changes).text(&secret), "");
        let back = vec![
            Change::Back {
                calls: 3,
                title: String::new(),
            },
            Change::Changed {
                r#ref: Ref(1),
                field: Field::Value,
                from: "\"old\"".into(),
                to: "\"new\"".into(),
            },
        ];
        let mut kept = back.clone();
        drop_echo(&mut kept, &typed, Ref(1), true);
        assert_eq!(kept, back, "a screen that is back keeps what a call wrote");
    }

    #[test]
    fn the_children_of_a_covered_group_take_its_under_keyboard_and_only_an_exception_is_said() {
        let mut t = RefTable::default();
        let child = |id: &str, top: u32, bottom: u32| {
            format!(
                r#"{{"p":0,"w":1,"cls":"android.widget.Button","b":[0,{top},400,{bottom}],"n":"{id}","text":"{id}","f":"vVe","a":["tap"]}}"#
            )
        };
        let nodes = [
            r#"{"p":-1,"w":1,"cls":"android.view.ViewGroup","b":[0,490,400,700],"n":"bar","desc":"Tab Bar","f":"vVe"}"#
                .to_string(),
            child("Edge", 490, 500),
            child("Items", 520, 620),
        ];
        let keyboard = |mut r: Rendered, shown: bool| {
            r.header.keyboard = shown.then_some(Rect {
                x: 0.0,
                y: 500.0,
                w: 400.0,
                h: 1500.0,
            });
            r
        };
        let clear = keyboard(screen(&mut t, &nodes), false);
        let covered = keyboard(screen(&mut t, &nodes), true);
        let text = covered.text(&Filters::default()).unwrap();
        assert!(
            text.contains(
                "@e1 group \"Tab Bar\" under-keyboard\n  @e2 button \"Edge\" above-keyboard\n  @e3 button \"Items\""
            ),
            "{text}"
        );
        assert_eq!(
            diff(&clear, &covered).text(&covered),
            "keyboard shown over @e1\n~ @e2 (none) → above-keyboard"
        );
        assert_eq!(diff(&covered, &clear).text(&clear), "keyboard hidden");
        let mut t = RefTable::default();
        let rows = buttons(&TEN);
        let (clear, covered) = (
            keyboard(screen(&mut t, &rows), false),
            keyboard(screen(&mut t, &rows), true),
        );
        assert_eq!(
            diff(&clear, &covered).text(&covered),
            "keyboard shown over @e1 @e2 @e3 @e4 @e5 @e6 @e7 @e8 @e9 @e10"
        );
    }
}
