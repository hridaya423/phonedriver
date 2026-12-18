//! Source Sight for Jetpack Compose (decisions D864 to D868): the file and line of each composable call on screen in
//! a debug build. `launch --source` starts the app with a JVMTI agent that loads phonedriver's reader into the app's
//! process before its first composition; the reader sends each composition group's `sourceInformation` and box, and
//! this module turns them into the calls of the app's own code.

use std::collections::{HashMap, HashSet};
use std::io::Read as _;

use phonedriver_core::device::{AppId, Result};
use phonedriver_core::error::Error;
use phonedriver_core::geometry::Rect;
use phonedriver_core::sight::Made;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::adb::Adb;
use crate::device::package_name;

/// The abstract socket the reader listens on, followed by the app's process id.
const SOCKET: &str = "phonedriver_compose_";
/// The largest reply read. The testbed's busiest Compose screen gave 90 KB.
const REPLY_LIMIT: u64 = 16 << 20;
/// The `oom_score_adj` from which Android counts an app as cached and may freeze it.
const CACHED: i32 = 900;
/// How long a reader is given to say its count. On 2026-12-03 a frozen app's reader took the connection and never
/// answered, and the daemon waited for good; an app can still be frozen between the listing and the ask.
const ASK_LIMIT: std::time::Duration = std::time::Duration::from_secs(1);
/// `WindowInspector`, which lists the app's windows to the reader, came in Android 10.
const MIN_API: u32 = 29;
const TMP: &str = "/data/local/tmp";
const AGENT: &str = "libphonedriver-compose.so";
const READER: &str = "phonedriver-compose.jar";

/// Packages whose calls are a library's, not the app's own code.
const LIBRARIES: [&str; 9] = [
    "androidx.",
    "android.",
    "kotlin.",
    "kotlinx.",
    "java.",
    "javax.",
    "com.google.android.",
    "com.google.accompanist.",
    "org.jetbrains.",
];

fn refused(detail: String) -> Error {
    Error::Refused { detail }
}

/// The hash the Compose compiler writes after a file's name: the package's Java `hashCode`, made positive, in base
/// 36 (`dev.phonedriver.testbed` is `puuhs2`).
pub(crate) fn package_hash(package: &str) -> String {
    let h = package
        .encode_utf16()
        .fold(0i32, |h, c| h.wrapping_mul(31).wrapping_add(i32::from(c)));
    let mut n = h.unsigned_abs();
    let mut digits = Vec::new();
    loop {
        digits.push(char::from_digit(n % 36, 36).unwrap_or('0'));
        n /= 36;
        if n == 0 {
            break;
        }
    }
    digits.iter().rev().collect()
}

/// Adds the packages of the classes one dex file names, from its type list.
pub(crate) fn dex_packages(dex: &[u8], into: &mut HashSet<String>) {
    let word = |at: usize| {
        dex.get(at..at + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    };
    let (Some(strings), Some(count), Some(types)) = (word(0x3C), word(0x40), word(0x44)) else {
        return;
    };
    for t in 0..count {
        let Some(at) = word(types + 4 * t).and_then(|s| word(strings + 4 * s)) else {
            return;
        };
        let mut p = at;
        while dex.get(p).is_some_and(|b| b & 0x80 != 0) {
            p += 1;
        }
        p += 1;
        let Some(rest) = dex.get(p..) else {
            continue;
        };
        let end = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
        let Ok(descriptor) = std::str::from_utf8(&rest[..end]) else {
            continue;
        };
        if let Some((package, _)) = descriptor
            .strip_prefix('L')
            .and_then(|d| d.strip_suffix(';'))
            .and_then(|class| class.rsplit_once('/'))
        {
            into.insert(package.replace('/', "."));
        }
    }
}

/// The hashes of the app's own packages: those of `packages` that are no library's.
pub(crate) fn own(packages: &HashSet<String>) -> HashSet<String> {
    packages
        .iter()
        .filter(|p| !LIBRARIES.iter().any(|l| p.starts_with(l)))
        .map(|p| package_hash(p))
        .collect()
}

/// One group's `sourceInformation`, as the Compose runtime's `parseSourceInformation` reads it.
#[derive(Debug, PartialEq)]
struct Info {
    call: bool,
    name: Option<String>,
    /// The 1-based line of each call the group makes, in call order, and whether it repeats (a call in a loop).
    lines: Vec<(Option<u32>, bool)>,
    /// Where each call starts in its file and how long it is, in characters.
    reach: Vec<Option<(u32, u32)>>,
    file: Option<String>,
    hash: Option<String>,
}

fn info(s: &str) -> Option<Info> {
    let b = s.as_bytes();
    let mut i = 0;
    let (mut call, mut name) = (false, None);
    if b.first() == Some(&b'C') {
        call = true;
        i = 1;
        if b.get(i) == Some(&b'C') {
            i += 1;
        }
        if b.get(i) == Some(&b'(') {
            let close = i + s[i..].find(')')?;
            name = Some(s[i + 1..close].to_string()).filter(|n| !n.is_empty());
            i = close + 1;
        }
    }
    while i + 1 < b.len() && b[i].is_ascii_alphabetic() && b[i + 1] == b'(' {
        let mut depth = 0;
        i += 2;
        while depth > 0 || *b.get(i)? != b')' {
            match b[i] {
                b'(' => depth += 1,
                b')' => depth -= 1,
                _ => {}
            }
            i += 1;
        }
        i += 1;
    }
    let (mut lines, mut reach) = (Vec::new(), Vec::new());
    if b.get(i) != Some(&b':') {
        while i < b.len() && b[i] != b':' {
            let repeats = b[i] == b'*';
            if repeats {
                i += 1;
            }
            let at = i + s[i..].find('@')?;
            let line = s[i..at].parse::<u32>().ok().map(|l| l + 1);
            i = at + 1 + s[at + 1..].find([',', ':']).unwrap_or(s.len() - at - 1);
            let span = s[at + 1..i]
                .split_once('L')
                .and_then(|(o, l)| Some((o.parse().ok()?, l.parse().ok()?)));
            if b.get(i) == Some(&b',') {
                i += 1;
            }
            lines.push((line, repeats));
            reach.push(span);
        }
    }
    let (file, hash) = s
        .get(i + 1..)
        .map(|rest| rest.split_once('#').unwrap_or((rest, "")))
        .unwrap_or_default();
    Some(Info {
        call,
        name,
        lines,
        reach,
        file: Some(file.to_string()).filter(|f| !f.is_empty()),
        hash: Some(hash.to_string()).filter(|h| !h.is_empty()),
    })
}

impl Info {
    /// The line of the call at `index` among this group's calls; calls past the list repeat from the first
    /// repeating one, as `SourceInformationContext.sourceLocation` reads them.
    fn line_of(&self, index: usize) -> Option<u32> {
        self.lines.get(self.entry(index))?.0
    }

    fn entry(&self, index: usize) -> usize {
        let n = self.lines.len();
        match self.lines.iter().position(|l| l.1) {
            Some(rep) if index >= n => (index - rep) % (n - rep) + rep,
            _ => index,
        }
    }
}

/// Where a group is in the slot table.
#[derive(Clone, Copy, PartialEq)]
enum Slot {
    /// A group the source information made up for an inline call or lambda: it holds no slot of its own.
    Marker,
    At(u32),
    /// A slot table whose indexes are not its order (Compose's link buffer).
    Unknown,
}

struct Group {
    info: Option<Info>,
    outer: Option<[f32; 4]>,
    inner: Option<[f32; 4]>,
    slot: Slot,
    kids: Vec<usize>,
    /// Its line cannot be told: Compose listed it out of place and its slot leaves two places open.
    unsure: bool,
    /// The file it would take from the groups above it cannot be told, for the same reason.
    fileless: bool,
    /// The repair put it here.
    moved: bool,
    /// The repair took a group out of its list or put one in.
    touched: bool,
}

type Edges = [f32; 4];

fn edges(b: &str, dx: f32, dy: f32) -> Option<Edges> {
    let v: Vec<f32> = b.split(',').filter_map(|x| x.parse().ok()).collect();
    (v.len() == 4).then(|| [v[0] + dx, v[1] + dy, v[2] + dx, v[3] + dy])
}

fn union(a: Option<Edges>, b: Edges) -> Edges {
    match a {
        Some(u) => [
            u[0].min(b[0]),
            u[1].min(b[1]),
            u[2].max(b[2]),
            u[3].max(b[3]),
        ],
        None => b,
    }
}

/// The first and last slot under each group, itself included.
fn spans(groups: &[Group]) -> Vec<Option<(u32, u32)>> {
    let mut span: Vec<Option<(u32, u32)>> = groups
        .iter()
        .map(|g| match g.slot {
            Slot::At(n) => Some((n, n)),
            _ => None,
        })
        .collect();
    for i in (0..groups.len()).rev() {
        for &k in &groups[i].kids {
            if let Some((a, b)) = span[k] {
                span[i] = Some(span[i].map_or((a, b), |(x, y)| (x.min(a), y.max(b))));
            }
        }
    }
    span
}

/// Puts back the groups Compose lists out of place after a recomposition. Compose adds a group a recomposition
/// inserts before the entry that holds the group it follows, and in the list of the nearest real group, outside an
/// inline lambda's made-up group (decision D900): `Early head` came after the `Early tail` drawn below it, and an `if`
/// branch in a `Column` landed beside the `Column` content. Each such group goes back by its slot: into the made-up
/// group whose slots surround it, after the entry before it. One at the edge of a made-up group may belong inside or
/// beside it; then its line, the lines that depend on its place, and the file it would take are not given. The edge is
/// judged by the nearest groups that stayed, since the ones moved before it may sit at the same edge.
fn repair(groups: &mut [Group]) {
    let span = spans(groups);
    let mut at = Placed {
        up: parents(groups),
        anchor: vec![None; groups.len()],
        next_kept: vec![None; groups.len()],
        first_kept: vec![None; groups.len()],
    };
    for (i, g) in groups.iter().enumerate() {
        at.kept(i, &g.kids);
    }
    let start = |i: usize| span[i].map(|s| s.0);
    for owner in (0..groups.len()).rev() {
        let kids = &groups[owner].kids;
        let mut later_min = u32::MAX;
        let mut out = vec![false; kids.len()];
        for (k, &kid) in kids.iter().enumerate().rev() {
            if let Some(s) = start(kid) {
                out[k] = later_min < s;
                later_min = later_min.min(s);
            }
        }
        if !out.contains(&true) {
            continue;
        }
        let moved: Vec<usize> = kids
            .iter()
            .zip(&out)
            .filter(|p| *p.1)
            .map(|p| *p.0)
            .collect();
        let kept: Vec<usize> = kids
            .iter()
            .zip(&out)
            .filter(|p| !*p.1)
            .map(|p| *p.0)
            .collect();
        at.kept(owner, &kept);
        groups[owner].kids = kept;
        groups[owner].touched = true;
        for x in moved {
            put(groups, &span, &mut at, owner, x);
        }
    }
}

/// What the repair keeps while it moves groups: each group's parent, the group that stayed in place right before each
/// moved one's run (`None` at the front), and the order of the groups that stayed in each list. Moved groups always
/// sit in a run right after a group that stayed, so the nearest groups that stayed around one are known without a
/// walk.
struct Placed {
    up: Vec<Option<usize>>,
    anchor: Vec<Option<usize>>,
    next_kept: Vec<Option<usize>>,
    first_kept: Vec<Option<usize>>,
}

impl Placed {
    fn kept(&mut self, owner: usize, kept: &[usize]) {
        self.first_kept[owner] = kept.first().copied();
        for w in kept.windows(2) {
            self.next_kept[w[0]] = Some(w[1]);
        }
        if let Some(&last) = kept.last() {
            self.next_kept[last] = None;
        }
    }
}

/// Where a group whose calls start at slot `s` goes in `kids`: after the last group that starts before it. A list's
/// groups that have slots are in slot order once repaired, and a group with none follows the one before it, so the
/// place is found by halving.
fn place_in(kids: &[usize], span: &[Option<(u32, u32)>], s: u32) -> usize {
    let key = |i: usize| kids[..=i].iter().rev().find_map(|&k| span[k].map(|p| p.0));
    let (mut below, mut above) = (0, kids.len());
    while below < above {
        let mid = (below + above) / 2;
        if key(mid).is_none_or(|k| k < s) {
            below = mid + 1;
        } else {
            above = mid;
        }
    }
    (0..below)
        .rev()
        .find(|&i| span[kids[i]].is_some())
        .map_or(0, |i| i + 1)
}

fn put(
    groups: &mut [Group],
    span: &[Option<(u32, u32)>],
    placed: &mut Placed,
    mut owner: usize,
    x: usize,
) {
    let Some((s, _)) = span[x] else {
        return;
    };
    let at = loop {
        let kids = &groups[owner].kids;
        let at = place_in(kids, span, s);
        match at.checked_sub(1).map(|i| kids[i]) {
            Some(p) if groups[p].slot == Slot::Marker && span[p].is_some_and(|sp| sp.1 > s) => {
                owner = p;
            }
            _ => break at,
        }
    };
    let before = at.checked_sub(1).map(|i| groups[owner].kids[i]);
    groups[owner].kids.insert(at, x);
    groups[owner].touched = true;
    groups[x].moved = true;
    placed.up[x] = Some(owner);
    let pred = match before {
        Some(q) if groups[q].moved => placed.anchor[q],
        other => other,
    };
    placed.anchor[x] = pred;
    let next = match pred {
        Some(q) => placed.next_kept[q],
        None => placed.first_kept[owner],
    };
    let marker = |k: Option<usize>| k.is_some_and(|k| groups[k].slot == Slot::Marker);
    let (pred_marker, next_marker) = (marker(pred), marker(next));
    if !(pred_marker || next_marker) {
        return;
    }
    if call(&groups[x]) {
        for i in at..groups[owner].kids.len() {
            let k = groups[owner].kids[i];
            groups[k].unsure = true;
        }
        if let Some(n) = next.filter(|_| next_marker) {
            for k in groups[n].kids.clone() {
                groups[k].unsure = true;
            }
        }
        return;
    }
    let up = &placed.up;
    let mut chains = vec![file_of(groups, up, owner)];
    let mut end = pred;
    while let Some(m) = end.filter(|&m| groups[m].slot == Slot::Marker) {
        chains.push(file_of(groups, up, m));
        end = groups[m].kids.last().copied();
    }
    if let Some(n) = next.filter(|_| next_marker) {
        chains.push(file_of(groups, up, n));
    }
    if chains.iter().any(|c| *c != chains[0]) {
        groups[x].fileless = true;
    }
}

fn call(g: &Group) -> bool {
    g.info.as_ref().is_some_and(|f| f.call)
}

/// The file and package hash a group's calls are in: its own, or the nearest group's above it that names one.
fn file_of(groups: &[Group], parents: &[Option<usize>], at: usize) -> Option<(String, String)> {
    let mut place = Some(at);
    while let Some(i) = place {
        if groups[i].fileless {
            return None;
        }
        if let Some(f) = groups[i].info.as_ref().filter(|f| f.file.is_some()) {
            return Some((f.file.clone()?, f.hash.clone().unwrap_or_default()));
        }
        place = parents[i];
    }
    None
}

/// A real group that carries no source information of its own: a `key`, a node, a node's content.
fn bare(g: &Group) -> bool {
    g.info.is_none() && g.slot != Slot::Marker
}

/// For each group, the group whose source information lists its call, its place among those calls, each group's calls
/// in order, and how many of its calls came before the first group with no source information in its list. A bare
/// group lists nothing: the calls under it are in the list of the group above it, where the code that runs them is.
struct Listed {
    owner: Vec<Option<usize>>,
    index: Vec<Option<usize>>,
    calls: Vec<Vec<usize>>,
    branch: Vec<Option<usize>>,
}

fn listed(groups: &[Group]) -> Listed {
    let n = groups.len();
    let mut l = Listed {
        owner: vec![None; n],
        index: vec![None; n],
        calls: vec![Vec::new(); n],
        branch: vec![None; n],
    };
    for p in (0..n).filter(|&p| groups[p].info.is_some()) {
        let mut todo: Vec<usize> = groups[p].kids.iter().rev().copied().collect();
        while let Some(k) = todo.pop() {
            l.owner[k] = Some(p);
            if bare(&groups[k]) {
                l.branch[p].get_or_insert(l.calls[p].len());
                todo.extend(groups[k].kids.iter().rev());
            } else if call(&groups[k]) {
                l.index[k] = Some(l.calls[p].len());
                l.calls[p].push(k);
            }
        }
    }
    l
}

/// Whether a group's calls no longer match the calls its source information lists (decision D904). Compose drops an
/// inline call's made-up group once a recomposition takes the last group out of it, and never makes it again, so the
/// calls after it would take the line of the call before them.
///
/// A list with a loop repeats from its first repeating call, and nothing on screen says where one round ends: a
/// `return@forEach` cuts a round short and the next round's calls take the lines of the ones skipped. A round can be cut
/// only between two calls that no later call of the round holds as arguments (their offsets say which), and every
/// round starts with the round's first widget. The calls are dealt round after round only when that is the one way to
/// split them into rounds; a branch in a loop of several calls may draw nothing anywhere, so such a loop gets none. The
/// calls before the loop must not carry a loop widget's name, as a loop call moved up into their places would, nor
/// follow a branch. Each place in a round must hold one widget, and the repair must not have changed the list.
fn lossy(groups: &[Group], listed: &Listed, p: usize) -> bool {
    let Some(info) = groups[p].info.as_ref().filter(|f| !f.lines.is_empty()) else {
        return false;
    };
    let calls = &listed.calls[p];
    let (m, n) = (calls.len(), info.lines.len());
    let Some(r) = info.lines.iter().position(|l| l.1) else {
        return m != n;
    };
    let name = |c: usize| groups[c].info.as_ref().map(|f| &f.name);
    let k = n - r;
    if groups[p].touched || m < r || (m - r) % k != 0 {
        return true;
    }
    let round: Vec<_> = calls[r..m.min(n)].iter().map(|&c| name(c)).collect();
    let branch = listed.branch[p];
    if (k > 1 && branch.is_some())
        || branch.is_some_and(|b| b < r)
        || calls[..r].iter().any(|&c| round.contains(&name(c)))
        || (n..m).any(|j| name(calls[j]) != name(calls[(j - r) % k + r]))
    {
        return true;
    }
    let held = |a: usize| {
        let off = info.reach[r + a].map(|x| x.0);
        (a + 1..k).any(|q| match (off, info.reach[r + q]) {
            (Some(o), Some((from, len))) => o >= from && o < from + len,
            _ => false,
        })
    };
    let steps: Vec<usize> = (1..k)
        .filter(|&a| info.reach.iter().any(Option::is_none) || !held(a - 1))
        .chain([k])
        .collect();
    let mut ways = vec![0u8; m + 1];
    ways[r] = 1;
    for j in r..m {
        if ways[j] == 0 || round.first() != Some(&name(calls[j])) {
            continue;
        }
        for &l in steps.iter().filter(|&&l| j + l <= m) {
            ways[j + l] = (ways[j + l] + ways[j]).min(2);
        }
    }
    ways[m] > 1
}

/// The file and package hash a group's calls are in, when the groups above it tell it for certain (decision D904).
/// Compose files a group a recomposition adds in the list of the nearest real group, before the entry that holds the
/// group it follows, or first when it follows none. So a group out of place was put back by the repair, and the groups
/// before the first made-up group of a real group's list may belong in that made-up group, or in one Compose dropped:
/// then the file is not told.
fn file_at(
    groups: &[Group],
    parent: &[Option<usize>],
    owner: &[Option<usize>],
    lossy: &[bool],
    rank: &Rank,
    at: usize,
) -> Option<(String, String)> {
    let mut x = at;
    loop {
        let g = &groups[x];
        if g.fileless {
            return None;
        }
        if let Some(f) = g.info.as_ref().filter(|f| f.file.is_some()) {
            return Some((f.file.clone()?, f.hash.clone().unwrap_or_default()));
        }
        let y = parent[x]?;
        let up = &groups[y];
        let list = owner[x]?;
        if g.moved && lossy[list] {
            return None;
        }
        if up.slot != Slot::Marker {
            let at = rank.at[x]?;
            let (first, last) = rank.markers[y];
            let leading = first.is_none_or(|f| f >= at);
            let later = last.is_some_and(|l| l >= at);
            if (bare(up) && lossy[list]) || (leading && !g.moved && (later || lossy[list])) {
                return None;
            }
        }
        x = y;
    }
}

/// Each group's place among its parent's groups, and where each list's first and last made-up groups are.
struct Rank {
    at: Vec<Option<usize>>,
    markers: Vec<(Option<usize>, Option<usize>)>,
}

impl Rank {
    fn of(groups: &[Group]) -> Rank {
        let mut at = vec![None; groups.len()];
        let markers = groups
            .iter()
            .map(|g| {
                for (i, &k) in g.kids.iter().enumerate() {
                    at[k] = Some(i);
                }
                let marker = |k: &usize| groups[*k].slot == Slot::Marker;
                (
                    g.kids.iter().position(marker),
                    g.kids.iter().rposition(marker),
                )
            })
            .collect();
        Rank { at, markers }
    }
}

/// Whether a group's calls take the wrong lines: its list lost calls, unless it is one loop of one call, whose calls
/// all take that call's line.
fn broken(groups: &[Group], lossy: &[bool], p: usize) -> bool {
    lossy[p]
        && !groups[p]
            .info
            .as_ref()
            .is_some_and(|f| matches!(f.lines[..], [(_, true)]))
}

/// The file of a group whose place in its list Compose may have moved, told by where its calls are (decision D905).
/// Compose only ever moves a group up, so the group is inside the call of the app's own code that it sits under. When
/// that call's text reaches over every call of the group, and the group's lines and offsets agree with those of the
/// other calls on screen in that file, the group is in that file.
fn contained(
    groups: &[Group],
    parent: &[Option<usize>],
    index: &[Option<usize>],
    broken: &[bool],
    seen: &HashMap<String, Vec<(u32, u32)>>,
    own: &HashSet<String>,
    at: usize,
) -> Option<(String, String)> {
    let info = groups[at].info.as_ref()?;
    let mine: Vec<(u32, u32)> = info
        .lines
        .iter()
        .zip(&info.reach)
        .filter_map(|(l, r)| Some((l.0?, r.as_ref()?.0)))
        .collect();
    if mine.is_empty() || mine.len() != info.lines.len() {
        return None;
    }
    let (mut child, mut up) = (at, parent[at]);
    while let Some(a) = up {
        if let Some(f) = groups[a].info.as_ref().filter(|f| f.file.is_some())
            && let Some(hash) = f.hash.as_ref().filter(|h| own.contains(*h))
        {
            let j = index[child]?;
            if broken[a] || groups[child].unsure {
                return None;
            }
            let (from, len) = (*f.reach.get(f.entry(j))?)?;
            let file = f.file.clone()?;
            let inside = mine.iter().all(|&(_, o)| o >= from && o < from + len);
            let fits = seen.get(&file).is_none_or(|known| {
                mine.iter().all(|&(line, o)| {
                    known.iter().all(|&(l, k)| {
                        (l >= line || k + (line - l) <= o) && (l <= line || o + (l - line) <= k)
                    })
                })
            });
            return (inside && fits).then(|| (file, hash.clone()));
        }
        if !bare(&groups[a]) {
            child = a;
        }
        up = parent[a];
    }
    None
}

/// Whether a group runs in the app's own code: the nearest real group above it that names its file is the app's.
fn home(groups: &[Group], parent: &[Option<usize>], own: &HashSet<String>, at: usize) -> bool {
    let mut x = Some(at);
    while let Some(i) = x {
        if let Some(f) = groups[i].info.as_ref().filter(|f| f.file.is_some())
            && groups[i].slot != Slot::Marker
        {
            return f.hash.as_ref().is_some_and(|h| own.contains(h));
        }
        x = parent[i];
    }
    false
}

fn parents(groups: &[Group]) -> Vec<Option<usize>> {
    let mut up = vec![None; groups.len()];
    for (i, g) in groups.iter().enumerate() {
        for &k in &g.kids {
            up[k] = Some(i);
        }
    }
    up
}

/// The calls of the app's own code on screen, parents before children, from a reader's reply, with their boxes in
/// points. `own` holds the package hashes of the app's own code.
pub(crate) fn made(reply: &str, own: &HashSet<String>) -> std::result::Result<Vec<Made>, String> {
    let mut lines = reply.lines();
    let head = lines.next().unwrap_or_default();
    if let Some(why) = head.strip_prefix("E ") {
        return Err(why.to_string());
    }
    let density = head
        .strip_prefix("compose ")
        .and_then(|h| h.split(' ').find_map(|w| w.strip_prefix("density=")))
        .and_then(|d| d.parse::<f32>().ok())
        .filter(|d| *d > 0.0)
        .ok_or_else(|| format!("the reply did not start with its density: {head:.60}"))?;
    let mut groups: Vec<Group> = Vec::new();
    let mut roots: Vec<usize> = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    let (mut dx, mut dy) = (0.0, 0.0);
    for line in lines {
        if let Some(offset) = line.strip_prefix("V ") {
            let mut it = offset.split(' ').filter_map(|v| v.parse::<f32>().ok());
            (dx, dy) = (it.next().unwrap_or(0.0), it.next().unwrap_or(0.0));
            continue;
        }
        let mut fields = line.split('\t');
        let Some(depth) = fields.next().and_then(|d| d.parse::<usize>().ok()) else {
            continue;
        };
        let info = fields.next().filter(|s| !s.is_empty()).and_then(info);
        let (mut slot, mut outer, mut inner) = (Slot::Marker, None, None);
        for f in fields {
            if let Some(n) = f.strip_prefix('#') {
                slot = n.parse().map_or(Slot::Unknown, Slot::At);
            } else if let Some(b) = f.strip_prefix('=') {
                inner = edges(b, dx, dy);
            } else {
                outer = edges(f, dx, dy);
            }
        }
        if slot == Slot::Unknown {
            return Err("its Compose runtime keeps its groups in its link buffer, where their order cannot be read, so no line is given".into());
        }
        stack.truncate(depth);
        let i = groups.len();
        match stack.last() {
            Some(&p) => groups[p].kids.push(i),
            None => roots.push(i),
        }
        groups.push(Group {
            info,
            outer,
            inner,
            slot,
            kids: Vec::new(),
            unsure: false,
            fileless: false,
            moved: false,
            touched: false,
        });
        stack.push(i);
    }
    repair(&mut groups);
    let parent = parents(&groups);
    let mut order = Vec::with_capacity(groups.len());
    let mut todo: Vec<usize> = roots.into_iter().rev().collect();
    while let Some(i) = todo.pop() {
        order.push(i);
        todo.extend(groups[i].kids.iter().rev());
    }
    let n = groups.len();
    let (mut outer, mut inner): (Vec<Option<Edges>>, Vec<Option<Edges>>) =
        (vec![None; n], vec![None; n]);
    for &i in order.iter().rev() {
        for &k in &groups[i].kids {
            if let Some(b) = groups[k].outer.or(outer[k]) {
                outer[i] = Some(union(outer[i], b));
            }
            if let Some(b) = groups[k].inner.or(inner[k]) {
                inner[i] = Some(union(inner[i], b));
            }
        }
    }
    let boxed = |i: usize| (groups[i].outer.or(outer[i]), groups[i].inner.or(inner[i]));
    let listed = listed(&groups);
    let (owner, index) = (&listed.owner, &listed.index);
    let rank = Rank::of(&groups);
    let rect = |b: Edges| Rect {
        x: b[0] / density,
        y: b[1] / density,
        w: (b[2] - b[0]) / density,
        h: (b[3] - b[1]) / density,
    };
    let mut made: Vec<Made> = Vec::new();
    let mut made_at: Vec<Option<usize>> = vec![None; n];
    let lossy: Vec<bool> = (0..n).map(|i| lossy(&groups, &listed, i)).collect();
    let broken: Vec<bool> = (0..n).map(|i| broken(&groups, &lossy, i)).collect();
    let mut seen: HashMap<String, Vec<(u32, u32)>> = HashMap::new();
    for f in groups.iter().filter_map(|g| g.info.as_ref()) {
        if let (Some(file), Some(hash)) = (&f.file, &f.hash)
            && own.contains(hash)
        {
            let known = seen.entry(file.clone()).or_default();
            for (l, r) in f.lines.iter().zip(&f.reach) {
                if let (Some(line), Some((o, _))) = (l.0, r) {
                    known.push((line, *o));
                }
            }
        }
    }
    for &i in &order {
        let (Some(p), Some(at)) = (owner[i], index[i]) else {
            continue;
        };
        let (Some(name), (Some(b), small)) = (
            groups[i].info.as_ref().and_then(|f| f.name.as_deref()),
            boxed(i),
        ) else {
            continue;
        };
        if b[2] <= b[0] || b[3] <= b[1] {
            continue;
        }
        let file = file_at(&groups, &parent, owner, &lossy, &rank, p)
            .or_else(|| contained(&groups, &parent, index, &broken, &seen, own, p));
        if file.as_ref().is_some_and(|f| !own.contains(&f.1)) {
            continue;
        }
        let line = groups[p]
            .info
            .as_ref()
            .and_then(|f| f.line_of(at))
            .filter(|_| !groups[i].unsure && !broken[p]);
        let (file, line, unsure) = match (file, line) {
            (Some((file, _)), Some(line)) => (file, line, false),
            _ if home(&groups, &parent, own, p) => (String::new(), 0, true),
            _ => continue,
        };
        let mut up = parent[i];
        let above = loop {
            match up {
                Some(a) if made_at[a].is_some() => break made_at[a],
                Some(a) => up = parent[a],
                None => break None,
            }
        };
        made_at[i] = Some(made.len());
        made.push(Made {
            widget: name.to_string(),
            file,
            line,
            parent: above,
            bounds: Some(rect(b)),
            inner: small
                .filter(|s| s[2] > s[0] && s[3] > s[1] && *s != b)
                .map(rect),
            boxed: true,
            unsure,
            repeats: groups[p].info.as_ref().is_some_and(|f| {
                f.lines
                    .iter()
                    .position(|l| l.1)
                    .is_some_and(|r| f.entry(at) >= r)
            }),
            ..Made::default()
        });
    }
    Ok(made)
}

/// How many times each app with a Compose reader has applied changes from recomposing, as `pid=count` words in pid
/// order (decision D908); `None` when no reader answers.
pub(crate) async fn changes(adb: &Adb, serial: &str) -> Option<String> {
    let listed = adb
        .shell(
            serial,
            &format!(
                "for s in $(grep -o '{SOCKET}[0-9]*' /proc/net/unix | sort -u); do echo $s $(cat /proc/${{s#{SOCKET}}}/oom_score_adj); done"
            ),
        )
        .await
        .ok()?
        .stdout_text();
    let mut words = Vec::new();
    for pid in awake(&listed) {
        let ask = async {
            let mut s = adb
                .open_abstract(serial, &format!("{SOCKET}{pid}"))
                .await
                .ok()?;
            s.write_all(b"changes\n").await.ok()?;
            let mut reply = Vec::new();
            (&mut s).take(64).read_to_end(&mut reply).await.ok()?;
            Some(reply)
        };
        if let Ok(Some(reply)) = tokio::time::timeout(ASK_LIMIT, ask).await {
            words.push(format!("{pid}={}", String::from_utf8_lossy(&reply).trim()));
        }
    }
    (!words.is_empty()).then(|| words.join(" "))
}

/// The pids of the readers listed as `<socket> <oom_score_adj>` whose app is not cached. Android freezes a cached
/// app, and its reader then takes a connection and never answers (decision D908).
fn awake(listed: &str) -> Vec<&str> {
    let mut pids: Vec<&str> = listed
        .lines()
        .filter_map(|l| {
            let mut words = l.split_whitespace();
            let pid = words.next()?.strip_prefix(SOCKET)?;
            let adj = words.next().and_then(|a| a.parse::<i32>().ok());
            adj.is_none_or(|a| a < CACHED).then_some(pid)
        })
        .collect();
    pids.sort_unstable();
    pids.dedup();
    pids
}

/// What the reader in `app` sends now, with the app's pid, or `None` when no reader runs there (the app was not
/// started with `launch --source`, or it was started again since).
pub(crate) async fn read(adb: &Adb, serial: &str, app: &str) -> Result<Option<(String, String)>> {
    let pids = adb
        .shell(serial, &format!("pidof {app}"))
        .await?
        .stdout_text();
    let Some(pid) = pids.split_whitespace().next() else {
        return Ok(None);
    };
    let Ok(mut s) = adb.open_abstract(serial, &format!("{SOCKET}{pid}")).await else {
        return Ok(None);
    };
    let lost =
        |e: std::io::Error| refused(format!("{app}'s Compose reader stopped answering: {e}"));
    if s.write_all(b"tree\n").await.is_err() {
        return Ok(None);
    }
    let mut reply = Vec::new();
    (&mut s)
        .take(REPLY_LIMIT)
        .read_to_end(&mut reply)
        .await
        .map_err(lost)?;
    Ok((!reply.is_empty()).then(|| {
        (
            pid.to_string(),
            String::from_utf8_lossy(&reply).into_owned(),
        )
    }))
}

/// What a reply's reader counted as it read the screen, as `pid=changes:layout`, to compare with what the readers
/// counted before (decision D908); `None` from a reader that does not tell.
pub(crate) fn drawn(pid: &str, reply: &str) -> Option<String> {
    let head = reply.lines().next()?.strip_prefix("compose ")?;
    let word = |key: &str| {
        head.split(' ')
            .find_map(|w| w.strip_prefix(key)?.strip_prefix('='))
    };
    Some(format!("{pid}={}:{}", word("changes")?, word("layout")?))
}

/// The native agent for `abi`, from the agent jar.
fn agent_for(jar: &[u8], abi: &str) -> Option<Vec<u8>> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(jar)).ok()?;
    let mut entry = zip.by_name(&format!("jvmti/{abi}/{AGENT}")).ok()?;
    let mut bytes = Vec::new();
    entry.read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

/// Whether the agent jar carries native agents: `android-agent/build.sh` leaves them out when it finds no NDK
/// (decision D871).
fn has_reader(jar: &[u8]) -> bool {
    zip::ZipArchive::new(std::io::Cursor::new(jar)).is_ok_and(|zip| {
        zip.file_names()
            .any(|n| n.is_ok_and(|n| n.starts_with("jvmti/")))
    })
}

/// The reader starts when the app first prepares `AndroidComposeView`, so an app without Compose would be started
/// with a reader that never runs (decision D902).
fn composed(name: &str, compose: bool) -> Result<()> {
    if compose {
        return Ok(());
    }
    Err(refused(format!(
        "{name} has no Jetpack Compose in its code, so there is no Compose reader to start in it and nothing was copied or restarted; `snapshot --source` gives the lines its layouts declare"
    )))
}

/// The agent for the device and the launcher activity to start, from the jar and what the device said to one shell
/// call: its API level, its processor, `run-as <app> id`, and the resolved launcher activity. Each refusal says why.
fn checked(jar: &[u8], name: &str, probe: &str) -> Result<(Vec<u8>, String)> {
    if !has_reader(jar) {
        return Err(refused(
            "this build of phonedriver has no Compose reader (built without the Android NDK)"
                .into(),
        ));
    }
    let mut said = probe.lines().map(str::trim);
    let api: u32 = said.next().and_then(|l| l.parse().ok()).unwrap_or(0);
    let abi = said.next().unwrap_or_default().to_string();
    let rest: Vec<&str> = said.collect();
    if api < MIN_API {
        return Err(refused(format!(
            "Compose source lines need Android 10 (API {MIN_API}) or later, where phonedriver can load its reader into an app; this device runs API {api}"
        )));
    }
    if !rest.iter().any(|l| l.starts_with("uid=")) {
        let why = rest
            .iter()
            .find(|l| l.starts_with("run-as:"))
            .copied()
            .unwrap_or("run-as refused it");
        return Err(refused(format!(
            "{name} is not a debuggable build ({why}), so phonedriver does not load its reader into it; a debug build (`./gradlew installDebug`) gives Compose lines"
        )));
    }
    let component = rest
        .iter()
        .rev()
        .find(|l| l.starts_with(&format!("{name}/")))
        .ok_or_else(|| {
            refused(format!(
                "{name} has no launcher activity to start it with its Compose reader"
            ))
        })?
        .to_string();
    let agent = agent_for(jar, &abi).ok_or_else(|| {
        refused(format!(
            "phonedriver has no Compose reader for this device's processor ({abi}); it has them for arm64-v8a, armeabi-v7a, x86_64 and x86"
        ))
    })?;
    Ok((agent, component))
}

/// Stops `app` and starts it again with the reader loaded before its first composition (decision D865). Refused for
/// an app that is not debuggable, below Android 10, and on an ABI phonedriver has no agent for.
pub(crate) async fn launch(adb: &Adb, serial: &str, app: &AppId) -> Result<()> {
    package_name(app)?;
    let name = &app.0;
    let probe = adb
        .shell(
            serial,
            &format!(
                "getprop ro.build.version.sdk; getprop ro.product.cpu.abi; run-as {name} id 2>&1; cmd package resolve-activity --brief -a android.intent.action.MAIN -c android.intent.category.LAUNCHER {name}"
            ),
        )
        .await?
        .stdout_text();
    let (agent, component) = checked(crate::agent::JAR, name, &probe)?;
    composed(name, crate::native::has_compose(adb, serial, name).await?)?;
    adb.push(serial, &agent, &format!("{TMP}/{AGENT}"), 0o644)
        .await?;
    adb.push(serial, crate::agent::JAR, &format!("{TMP}/{READER}"), 0o644)
        .await?;
    let copied = adb
        .shell(
            serial,
            &format!(
                "run-as {name} sh -c 'mkdir -p code_cache && rm -f code_cache/{AGENT} code_cache/{READER} && cp {TMP}/{AGENT} {TMP}/{READER} code_cache/ && chmod 444 code_cache/{READER} && echo copied' 2>&1; rm -f {TMP}/{AGENT} {TMP}/{READER}"
            ),
        )
        .await?
        .stdout_text();
    if !copied.contains("copied") {
        return Err(refused(format!(
            "the Compose reader could not be put in {name}'s own folder: {}",
            copied.trim()
        )));
    }
    let cache = format!("/data/data/{name}/code_cache");
    let started = adb
        .shell(
            serial,
            &format!(
                "am start -S -W -n {component} --attach-agent {cache}/{AGENT}={cache}/{READER} 2>&1"
            ),
        )
        .await?
        .stdout_text();
    if started.contains("Status: ok") {
        Ok(())
    } else {
        Err(refused(format!(
            "{name} did not start with its Compose reader: {}",
            started.trim()
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use phonedriver_core::element::{Actions, Element, ElementState, Ref, Role, Source};
    use phonedriver_core::sight::Sight;

    fn at(s: &Sight, px: [f32; 4]) -> String {
        const DENSITY: f32 = 2.625;
        let e = Element {
            r#ref: Ref(1),
            role: Role::Button,
            label: None,
            value: None,
            hint: None,
            id: None,
            bounds: Rect {
                x: px[0] / DENSITY,
                y: px[1] / DENSITY,
                w: (px[2] - px[0]) / DENSITY,
                h: (px[3] - px[1]) / DENSITY,
            },
            state: ElementState::empty(),
            actions: Actions::empty(),
            position: None,
            collection: None,
            source: Source::Tree,
            children: Vec::new(),
        };
        s.spot(&e, None)
            .map(|spot| spot.line())
            .unwrap_or_else(|u| format!("{u:?}"))
    }

    /// Each labelled element of a recorded stress state, scored against the line its label sits on: how many got a
    /// line, and the wrong ones.
    fn score(
        reply: &str,
        json: &str,
        truth: &std::collections::HashMap<String, String>,
    ) -> (usize, usize, Vec<String>) {
        let s = Sight {
            framework: "Compose".into(),
            root: String::new(),
            made: made(reply, &own(&["dev.review.stress".to_string()].into())).unwrap(),
            note: None,
            drawn: None,
        };
        let json: serde_json::Value = serde_json::from_str(json).unwrap();
        let (mut total, mut placed, mut wrong) = (0, 0, Vec::new());
        let mut todo = vec![&json];
        while let Some(v) = todo.pop() {
            match v {
                serde_json::Value::Array(a) => todo.extend(a),
                serde_json::Value::Object(o) => {
                    todo.extend(o.values());
                    let (Some(label), Some(b)) =
                        (o.get("label").and_then(|l| l.as_str()), o.get("bounds"))
                    else {
                        continue;
                    };
                    let tok: String = label.chars().take_while(|c| *c != '-').collect();
                    let Some(want) = truth.get(&tok) else {
                        continue;
                    };
                    total += 1;
                    let f = |k: &str| b[k].as_f64().unwrap() as f32;
                    let px = [f("x"), f("y"), f("x") + f("w"), f("y") + f("h")].map(|v| v * 2.625);
                    if let Some((place, _)) = at(&s, px).split_once("  ") {
                        placed += 1;
                        if place != want {
                            wrong.push(format!("{label} got {place} is {want}"));
                        }
                    }
                }
                _ => {}
            }
        }
        (placed, total, wrong)
    }

    fn truth(text: &str) -> std::collections::HashMap<String, String> {
        text.lines()
            .filter_map(|l| l.split_once(' '))
            .map(|(t, at)| (t.to_string(), at.to_string()))
            .collect()
    }

    /// Screens of the stress app (dev.review.stress) after recompositions, on Compose 1.9.4: an `if` in a `Column`
    /// whose lambda's group Compose dropped (case B, D), an inline call whose group it dropped before the calls
    /// after it (C), an inline function's branch filed in the caller's file (A).
    #[test]
    fn a_recomposed_screen_gives_no_line_it_cannot_tell() {
        let truth = truth(include_str!("../tests/fixtures/compose/stress/truth.txt"));
        let states = [
            (
                include_str!("../tests/fixtures/compose/stress/s00-1-3.reply"),
                include_str!("../tests/fixtures/compose/stress/s00-1-3.json"),
            ),
            (
                include_str!("../tests/fixtures/compose/stress/s01-4-48.reply"),
                include_str!("../tests/fixtures/compose/stress/s01-4-48.json"),
            ),
            (
                include_str!("../tests/fixtures/compose/stress/s06-7-243.reply"),
                include_str!("../tests/fixtures/compose/stress/s06-7-243.json"),
            ),
            (
                include_str!("../tests/fixtures/compose/stress/s11-1-399.reply"),
                include_str!("../tests/fixtures/compose/stress/s11-1-399.json"),
            ),
        ];
        let (mut placed, mut total) = (0, 0);
        for (reply, json) in states {
            let (p, t, wrong) = score(reply, json, &truth);
            assert_eq!(wrong, Vec::<String>::new());
            (placed, total) = (placed + p, total + t);
        }
        assert!(placed * 2 >= total, "placed {placed} of {total}");
    }

    #[test]
    fn the_package_hash_is_the_one_the_compose_compiler_writes() {
        assert_eq!(package_hash("dev.phonedriver.testbed"), "puuhs2");
        assert_eq!(package_hash("androidx.compose.material3"), "uh7d8r");
        assert_eq!(package_hash("androidx.compose.runtime"), "9igjgp");
    }

    #[test]
    fn source_information_gives_each_call_its_line() {
        let button = info("C(Button)P(1)65@2818L233,69@3068L743:ComposeScreen.kt#puuhs2").unwrap();
        assert_eq!(
            button,
            Info {
                call: true,
                name: Some("Button".into()),
                lines: vec![(Some(66), false), (Some(70), false)],
                reach: vec![Some((2818, 233)), Some((3068, 743))],
                file: Some("ComposeScreen.kt".into()),
                hash: Some("puuhs2".into()),
            }
        );
        let item = info("CN(n)*99@4518L125,97@4396L274:ComposeScreen.kt#puuhs2").unwrap();
        assert_eq!((item.call, item.name.as_deref()), (true, None));
        assert_eq!(item.line_of(1), Some(98));
        assert_eq!(
            item.line_of(2),
            Some(100),
            "past the list, calls repeat from the first repeating one"
        );
        let remember = info("CC(remember):ComposeScreen.kt#9igjgp").unwrap();
        assert_eq!(remember.name.as_deref(), Some("remember"));
        assert!(remember.lines.is_empty());
        let plain = info("94@3678L205").unwrap();
        assert!(!plain.call && plain.file.is_none());
        assert_eq!(plain.line_of(0), Some(95));
    }

    fn review() -> HashSet<String> {
        own(&[
            "dev.review.compose".to_string(),
            "dev.review.compose.widgets".to_string(),
        ]
        .into())
    }

    #[test]
    fn a_group_listed_out_of_place_goes_back_by_its_slot_or_gives_no_line() {
        let reply = |body: &str| format!("compose density=1\nV 0 0\n{body}");
        let lines = |r: &str| -> Vec<(String, u32)> {
            made(r, &review())
                .unwrap()
                .iter()
                .filter(|m| !m.unsure)
                .map(|m| (m.widget.clone(), m.line))
                .collect()
        };
        let inside = reply(
            "0\tC(Screen)9@1L5:S.kt#f6hl9x\t#0\n\
             1\tC9@2L5,11@4L5:S.kt#f6hl9x\n\
             2\t30@3L5\t#3\n\
             3\tC(Text)\t#4\t0,20,10,30\n\
             2\tC(Text)\t#1\t0,0,10,10\n\
             2\tC(Text)\t#5\t0,40,10,50\n",
        );
        assert_eq!(
            lines(&inside),
            [
                ("Text".into(), 10),
                ("Text".into(), 31),
                ("Text".into(), 12)
            ],
            "the branch between two calls is put back between them"
        );
        let hoisted = reply(
            "0\tC(Screen)9@1L5:S.kt#f6hl9x\t#0\n\
             1\t\t#1\n\
             2\t30@3L5\t#4\n\
             3\tC(Text)\t#5\t0,20,10,30\n\
             2\tC9@2L5,11@4L5:S.kt#f6hl9x\n\
             3\tC(Text)\t#2\t0,0,10,10\n\
             3\tC(Text)\t#6\t0,40,10,50\n",
        );
        assert_eq!(
            lines(&hoisted),
            [
                ("Text".into(), 10),
                ("Text".into(), 31),
                ("Text".into(), 12)
            ],
            "a branch Compose put beside an inline lambda's group goes back into it"
        );
        let edge = reply(
            "0\tC(Screen)9@1L5:S.kt#f6hl9x\t#0\n\
             1\tC(Box)7@0L1,8@0L1:S.kt#f6hl9x\t#1\n\
             2\tC(Text)\t#6\t0,40,10,50\n\
             2\tC9@2L5,11@4L5:S.kt#f6hl9x\n\
             3\tC(Text)\t#2\t0,0,10,10\n",
        );
        assert_eq!(
            lines(&edge),
            [("Box".into(), 10)],
            "a call after an inline lambda's last one may be inside it or beside it, so it gets no line, nor do \
             the lambda's calls, whose list it may complete"
        );
        assert!(
            made(&reply("0\tC(Screen):S.kt#f6hl9x\t#?\n"), &review())
                .unwrap_err()
                .contains("link buffer")
        );
    }

    #[test]
    fn a_dex_names_its_classes_packages_and_the_app_s_own_are_those_of_no_library() {
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(crate::agent::JAR)).unwrap();
        let mut dex = Vec::new();
        zip.by_name("classes.dex")
            .unwrap()
            .read_to_end(&mut dex)
            .unwrap();
        let mut packages = HashSet::new();
        dex_packages(&dex, &mut packages);
        assert!(packages.contains("dev.phonedriver.agent"), "{packages:?}");
        assert!(packages.contains("android.view"), "{packages:?}");
        let mine = own(&packages);
        assert!(mine.contains(&package_hash("dev.phonedriver.agent")));
        assert!(!mine.contains(&package_hash("android.view")));
        assert!(!mine.contains(&package_hash("java.lang")));
    }
}
