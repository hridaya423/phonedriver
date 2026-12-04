//! What an app keeps on disk, read at two points and compared (decisions D452 to D455): preference files, files,
//! and SQLite tables. A value that looks like a secret is never shown.

use std::collections::{BTreeMap, BTreeSet};

/// Tables of at most this many rows are compared row by row; a larger one by its count.
pub const SMALL_TABLE: u64 = 50;

/// How much of a shown value is kept.
const SHOWN_CHARS: usize = 60;

const SECRET_WORDS: &[&str] = &[
    "token",
    "password",
    "passwd",
    "pwd",
    "secret",
    "auth",
    "authorization",
    "bearer",
    "cookie",
    "credential",
    "credentials",
    "session",
    "sessionid",
    "apikey",
    "otp",
    "passcode",
    "pin",
    "jwt",
    "signature",
];

const KEY_QUALIFIERS: &[&str] = &[
    "api",
    "private",
    "secret",
    "access",
    "auth",
    "encryption",
    "signing",
    "license",
    "master",
];

const SECRET_PREFIXES: &[&str] = &[
    "sk-",
    "sk_",
    "pk_live",
    "pk_test",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "github_pat_",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "AKIA",
    "AIza",
    "ya29.",
    "Bearer ",
    "Basic ",
];

/// The words of a key: split at anything that is not a letter or digit and at a lower-to-upper change, lowercased.
fn words(key: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut last_lower = false;
    for c in key.chars() {
        if !c.is_alphanumeric() {
            if !word.is_empty() {
                out.push(std::mem::take(&mut word));
            }
            last_lower = false;
            continue;
        }
        if c.is_uppercase() && last_lower && !word.is_empty() {
            out.push(std::mem::take(&mut word));
        }
        last_lower = c.is_lowercase() || c.is_ascii_digit();
        word.extend(c.to_lowercase());
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

fn key_names_a_secret(key: &str) -> bool {
    let words = words(key);
    words.iter().any(|w| SECRET_WORDS.contains(&w.as_str()))
        || words.iter().any(|w| w == "key")
            && words.iter().any(|w| KEY_QUALIFIERS.contains(&w.as_str()))
}

fn looks_like_jwt(value: &str) -> bool {
    let parts: Vec<&str> = value.split('.').collect();
    parts.len() == 3
        && parts.iter().all(|p| {
            p.len() >= 8
                && p.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '=')
        })
}

fn looks_like_a_long_random_run(value: &str) -> bool {
    let v = value.trim();
    if v.len() < 24 || v.contains(char::is_whitespace) {
        return false;
    }
    let hex = v.len() >= 32 && v.chars().all(|c| c.is_ascii_hexdigit());
    let base64 = v
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=' | '-' | '_'))
        && v.chars().any(|c| c.is_ascii_lowercase())
        && v.chars().any(|c| c.is_ascii_uppercase())
        && v.chars().any(|c| c.is_ascii_digit());
    hex || base64
}

fn value_looks_secret(value: &str) -> bool {
    let v = value.trim();
    SECRET_PREFIXES.iter().any(|p| v.starts_with(p))
        || looks_like_jwt(v)
        || looks_like_a_long_random_run(v)
}

/// What to show for a stored value: the value cut to a readable length, or `•••(n)` with its length when its key
/// names a secret or the value looks like one. An empty value is shown as it is.
pub fn shown(key: &str, value: &str) -> String {
    if value.is_empty() {
        return String::new();
    }
    if key_names_a_secret(key) || value_looks_secret(value) {
        return format!("•••({})", value.chars().count());
    }
    let mut chars = value.chars();
    let head: String = chars.by_ref().take(SHOWN_CHARS).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

/// A table name that can go into a command without quoting.
pub fn plain_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The tables of a `.tables` listing worth reading: the app's own, with names that need no quoting.
pub fn own_tables(listing: &str) -> Vec<String> {
    listing
        .split_whitespace()
        .filter(|t| {
            plain_name(t)
                && !["android_metadata", "room_master_table", "sqlite_sequence"].contains(t)
        })
        .map(str::to_string)
        .collect()
}

/// The `sqlite3` statements that print each table's mark, count, first rows and end mark, for [`parse_tables`].
pub fn table_statements(tables: &[String]) -> Vec<String> {
    tables
        .iter()
        .flat_map(|t| {
            [
                format!(".print T {t}"),
                format!("select count(*) from {t}"),
                format!("select * from {t} limit {}", SMALL_TABLE + 1),
                ".print END".to_string(),
            ]
        })
        .collect()
}

/// The tables of one database from what [`table_statements`] printed, by `<db>/<table>`.
pub fn parse_tables(db: &str, out: &str) -> BTreeMap<String, Table> {
    let mut tables = BTreeMap::new();
    let mut lines = out.lines();
    while let Some(line) = lines.next() {
        let Some(name) = line.strip_prefix("T ") else {
            continue;
        };
        let rows: u64 = lines
            .next()
            .and_then(|l| l.trim().parse().ok())
            .unwrap_or(0);
        let mut body = Vec::new();
        for l in lines.by_ref() {
            if l == "END" {
                break;
            }
            body.push(l);
        }
        let small = (rows <= SMALL_TABLE).then(|| {
            body.iter()
                .map(|r| {
                    (
                        r.split('|').next().unwrap_or("").to_string(),
                        (*r).to_string(),
                    )
                })
                .collect()
        });
        tables.insert(format!("{db}/{name}"), Table { rows, small });
    }
    tables
}

/// A table row as shown: each cell by its shape alone, since the row carries no column names.
fn shown_row(row: &str) -> String {
    row.split('|')
        .map(|cell| shown("", cell))
        .collect::<Vec<_>>()
        .join("|")
}

fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let pat = format!("{name}=\"");
    let start = tag.find(&pat)? + pat.len();
    let end = tag[start..].find('"')? + start;
    Some(unescape(&tag[start..end]))
}

/// The entries of a SharedPreferences file, as `key` and the text of its value (a `<string>`'s body, or the `value`
/// attribute of a boolean, int, long or float, or the members of a set joined by commas).
pub fn parse_preferences(xml: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut rest = xml;
    while let Some(open) = rest.find('<') {
        rest = &rest[open + 1..];
        let Some(close) = rest.find('>') else { break };
        let tag = &rest[..close];
        let kind = tag.split_whitespace().next().unwrap_or("");
        let Some(name) = attribute(tag, "name") else {
            continue;
        };
        let self_closing = tag.ends_with('/');
        match kind {
            "boolean" | "int" | "long" | "float" => {
                out.insert(name, attribute(tag, "value").unwrap_or_default());
            }
            "string" if self_closing => {
                out.insert(name, String::new());
            }
            "string" => {
                let body = &rest[close + 1..];
                let end = body.find("</string>").unwrap_or(body.len());
                out.insert(name, unescape(&body[..end]));
            }
            "set" => {
                let body = &rest[close + 1..];
                let end = body.find("</set>").unwrap_or(body.len());
                let members: Vec<String> = body[..end]
                    .split("</string>")
                    .filter_map(|m| m.split_once('>').map(|(_, v)| unescape(v)))
                    .collect();
                out.insert(name, members.join(","));
            }
            _ => {}
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub size: u64,
    pub modified: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Table {
    pub rows: u64,
    /// Each row's first column and the whole row's text, for a table of `SMALL_TABLE` rows or fewer.
    pub small: Option<BTreeMap<String, String>>,
}

/// The app's data at one moment. It is held in memory and never written to disk.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Snapshot {
    pub preferences: BTreeMap<String, BTreeMap<String, String>>,
    pub files: BTreeMap<String, File>,
    pub tables: BTreeMap<String, Table>,
    /// A database file was present and the device has no `sqlite3` to read it with.
    pub unread_databases: BTreeSet<String>,
}

/// Each preference entry, table row and file the app holds now and did not at the baseline, with how many entries it
/// counts for.
pub fn added(before: &Snapshot, after: &Snapshot) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    for (file, entries) in &after.preferences {
        let had = before.preferences.get(file);
        for key in entries.keys() {
            if had.is_none_or(|had| !had.contains_key(key)) {
                out.push((format!("pref {file} {key}"), 1));
            }
        }
    }
    for (name, table) in &after.tables {
        let had = before.tables.get(name);
        let rows = match (had.map(|t| (t.rows, &t.small)), &table.small) {
            (Some((_, Some(old))), Some(now)) => {
                now.keys().filter(|id| !old.contains_key(*id)).count() as u64
            }
            (had, _) => table.rows.saturating_sub(had.map_or(0, |(rows, _)| rows)),
        };
        if rows > 0 {
            let s = if rows == 1 { "" } else { "s" };
            out.push((format!("row {name} ({rows} row{s})"), rows));
        }
    }
    for path in after.files.keys() {
        if !before.files.contains_key(path) {
            out.push((format!("file {path}"), 1));
        }
    }
    out
}

/// The preference entries and table rows written since the baseline that hold a secret: a key that names one, a value
/// shaped like one, or a value `typed` knows as text the caller marked secret. Each is shown masked. A file's contents
/// are not read, so a secret written to a plain file is not found.
pub fn secrets(before: &Snapshot, after: &Snapshot, typed: &dyn Fn(&str) -> bool) -> Vec<String> {
    let masked = |value: &str| format!("•••({})", value.chars().count());
    let mut out = Vec::new();
    for (file, entries) in &after.preferences {
        for (key, value) in entries {
            let old = before.preferences.get(file).and_then(|had| had.get(key));
            let named = !matches!(value.as_str(), "" | "true" | "false")
                && (key_names_a_secret(key) || value_looks_secret(value));
            if old == Some(value) || !(named || typed(value)) {
                continue;
            }
            let did = if old.is_none() { "added" } else { "changed to" };
            out.push(format!("pref {file} {key}: {did} {}", masked(value)));
        }
    }
    let secret = |cell: &str| value_looks_secret(cell) || typed(cell);
    for (name, table) in &after.tables {
        let old = before.tables.get(name).and_then(|t| t.small.as_ref());
        for (id, row) in table.small.iter().flatten() {
            if old.and_then(|old| old.get(id)) == Some(row) || !row.split('|').any(secret) {
                continue;
            }
            let cells: Vec<String> = row
                .split('|')
                .map(|cell| {
                    if secret(cell) {
                        masked(cell)
                    } else {
                        shown("", cell)
                    }
                })
                .collect();
            out.push(format!("row {name}: wrote {}", cells.join("|")));
        }
    }
    out
}

/// The lines that say what changed between two snapshots, in the order preferences, rows, files.
pub fn diff(before: &Snapshot, after: &Snapshot) -> Vec<String> {
    let mut out = Vec::new();
    let names: BTreeSet<&String> = before
        .preferences
        .keys()
        .chain(after.preferences.keys())
        .collect();
    let none = BTreeMap::new();
    for file in names {
        let (a, b) = (
            before.preferences.get(file).unwrap_or(&none),
            after.preferences.get(file).unwrap_or(&none),
        );
        let keys: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
        for key in keys {
            match (a.get(key), b.get(key)) {
                (None, Some(v)) => out.push(format!("pref {file} {key}: added {}", shown(key, v))),
                (Some(v), None) => out.push(format!(
                    "pref {file} {key}: removed (was {})",
                    shown(key, v)
                )),
                (Some(x), Some(y)) if x != y => out.push(format!(
                    "pref {file} {key}: {} -> {}",
                    shown(key, x),
                    shown(key, y)
                )),
                _ => {}
            }
        }
    }
    let tables: BTreeSet<&String> = before.tables.keys().chain(after.tables.keys()).collect();
    for table in tables {
        let empty = Table::default();
        let (a, b) = (
            before.tables.get(table).unwrap_or(&empty),
            after.tables.get(table).unwrap_or(&empty),
        );
        let missing = if before.tables.contains_key(table) {
            ""
        } else {
            " (new table)"
        };
        let mut notes = Vec::new();
        let new_table = BTreeMap::new();
        let x = a
            .small
            .as_ref()
            .or_else(|| (!before.tables.contains_key(table)).then_some(&new_table));
        if let (Some(x), Some(y)) = (x, &b.small) {
            for (id, row) in y {
                match x.get(id) {
                    None => notes.push(format!("added {}", shown_row(row))),
                    Some(old) if old != row => {
                        notes.push(format!("{} -> {}", shown_row(old), shown_row(row)));
                    }
                    _ => {}
                }
            }
            for (id, row) in x {
                if !y.contains_key(id) {
                    notes.push(format!("removed {}", shown_row(row)));
                }
            }
        }
        if a.rows == b.rows && notes.is_empty() {
            continue;
        }
        let count = if a.rows == b.rows {
            format!("{} rows", b.rows)
        } else {
            format!("{} -> {} rows{missing}", a.rows, b.rows)
        };
        let mut line = format!("row {table}: {count}");
        for note in notes {
            line.push_str(", ");
            line.push_str(&note);
        }
        out.push(line);
    }
    let files: BTreeSet<&String> = before.files.keys().chain(after.files.keys()).collect();
    for path in files {
        match (before.files.get(path), after.files.get(path)) {
            (None, Some(f)) => out.push(format!("file {path}: added ({} B)", f.size)),
            (Some(_), None) => out.push(format!("file {path}: removed")),
            (Some(x), Some(y)) if x.size != y.size => {
                out.push(format!("file {path}: {} B -> {} B", x.size, y.size));
            }
            (Some(x), Some(y)) if x.modified != y.modified => {
                out.push(format!("file {path}: rewritten ({} B)", y.size));
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_that_names_a_secret_or_a_value_that_looks_like_one_is_shown_as_dots_and_its_length() {
        assert_eq!(shown("password", "hunter22"), "•••(8)");
        assert_eq!(shown("authToken", "x"), "•••(1)");
        assert_eq!(shown("user_session_id", "42"), "•••(2)");
        assert_eq!(shown("apiKey", "abc"), "•••(3)");
        assert_eq!(
            shown(
                "note",
                "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiI0MiJ9.c2lnbmF0dXJlLWJ5dGVz"
            ),
            "•••(58)"
        );
        assert_eq!(shown("x", "sk-live-1234567890"), "•••(18)");
        assert_eq!(
            shown("x", "ghp_abcdefghijklmnopqrstuvwxyz0123456789"),
            "•••(40)"
        );
        assert_eq!(shown("x", "3f7a9c1e5b2d4a6c8e0f1a2b3c4d5e6f"), "•••(32)");
        assert_eq!(shown("x", "dGhpcyBpcyBhIHNlY3JldCB2YWx1ZQAbCd1"), "•••(35)");
    }

    #[test]
    fn ordinary_values_and_keys_are_shown_and_a_long_one_is_cut() {
        assert_eq!(shown("dark_mode", "true"), "true");
        assert_eq!(shown("sort_key", "name"), "name");
        assert_eq!(shown("shipping_address", "1 Main Street"), "1 Main Street");
        assert_eq!(
            shown("greeting", "hello world, this is a plain sentence"),
            "hello world, this is a plain sentence"
        );
        assert_eq!(shown("note", ""), "");
        let long = "word ".repeat(30);
        assert!(shown("bio", &long).ends_with('…'));
        assert_eq!(shown("bio", &long).chars().count(), 61);
    }

    #[test]
    fn preference_files_read_each_kind_of_entry_and_their_escapes() {
        let xml = r#"<?xml version='1.0' encoding='utf-8' standalone='yes' ?>
<map>
    <boolean name="dark_mode" value="true" />
    <int name="launches" value="3" />
    <string name="note">a &amp; b</string>
    <string name="empty" />
    <set name="tags"><string>x</string><string>y</string></set>
</map>"#;
        let p = parse_preferences(xml);
        assert_eq!(p["dark_mode"], "true");
        assert_eq!(p["launches"], "3");
        assert_eq!(p["note"], "a & b");
        assert_eq!(p["empty"], "");
        assert_eq!(p["tags"], "x,y");
    }

    #[test]
    fn tables_come_with_their_counts_and_small_ones_with_their_rows() {
        let out = "T orders\n2\n1|tea|1\n2|tea|2\nEND\nT big\n500\n1|x\nEND\n";
        let t = parse_tables("databases/orders.db", out);
        assert_eq!(t["databases/orders.db/orders"].rows, 2);
        assert_eq!(
            t["databases/orders.db/orders"].small.as_ref().unwrap()["2"],
            "2|tea|2"
        );
        assert!(t["databases/orders.db/big"].small.is_none());
    }

    #[test]
    fn each_table_is_asked_for_its_count_and_rows_and_the_platforms_own_are_left_out() {
        assert_eq!(
            own_tables("android_metadata orders  room_master_table sqlite_sequence we\"ird"),
            ["orders"]
        );
        assert_eq!(
            table_statements(&["orders".to_string()]),
            [
                ".print T orders",
                "select count(*) from orders",
                "select * from orders limit 51",
                ".print END"
            ]
        );
    }

    #[test]
    fn a_file_rewritten_at_the_same_size_is_named() {
        let mut before = Snapshot::default();
        before.files.insert(
            "files/receipt.txt".into(),
            File {
                size: 7,
                modified: 100,
            },
        );
        let mut after = before.clone();
        after.files.get_mut("files/receipt.txt").unwrap().modified = 103;
        assert_eq!(
            diff(&before, &after),
            ["file files/receipt.txt: rewritten (7 B)"]
        );
    }

    #[test]
    fn a_row_cell_that_looks_like_a_secret_is_masked_by_its_shape() {
        let mut before = Snapshot::default();
        before.tables.insert(
            "a.db/t".into(),
            Table {
                rows: 0,
                small: Some(BTreeMap::new()),
            },
        );
        let mut after = before.clone();
        let t = after.tables.get_mut("a.db/t").unwrap();
        t.rows = 1;
        t.small.as_mut().unwrap().insert(
            "1".into(),
            "1|tea|eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiI0MiJ9.c2lnbmF0dXJl|sk-live1234".into(),
        );
        let out = diff(&before, &after).join("\n");
        assert!(
            out.contains("row a.db/t: 0 -> 1 rows, added 1|tea|•••(50)|•••(11)"),
            "{out}"
        );
        assert!(!out.contains("eyJ"), "{out}");
    }

    #[test]
    fn added_counts_new_entries_rows_and_files_and_secrets_name_only_what_was_written() {
        let mut before = Snapshot::default();
        before.preferences.insert(
            "s".into(),
            [("auth_token".to_string(), "old".to_string())].into(),
        );
        before.tables.insert(
            "a.db/t".into(),
            Table {
                rows: 60,
                small: None,
            },
        );
        let mut after = before.clone();
        after
            .preferences
            .get_mut("s")
            .unwrap()
            .insert("pin_enabled".into(), "true".into());
        after.tables.get_mut("a.db/t").unwrap().rows = 63;
        after.tables.insert(
            "a.db/u".into(),
            Table {
                rows: 1,
                small: Some([("1".to_string(), "1|sk-live1234".to_string())].into()),
            },
        );
        assert_eq!(
            added(&before, &after),
            [
                ("pref s pin_enabled".to_string(), 1),
                ("row a.db/t (3 rows)".to_string(), 3),
                ("row a.db/u (1 row)".to_string(), 1),
            ]
        );
        assert_eq!(
            secrets(&before, &after, &|_| false),
            ["row a.db/u: wrote 1|•••(11)"]
        );
        after
            .preferences
            .get_mut("s")
            .unwrap()
            .insert("auth_token".into(), "new".into());
        assert_eq!(
            secrets(&before, &after, &|_| false)[0],
            "pref s auth_token: changed to •••(3)"
        );
    }

    #[test]
    fn the_diff_names_each_changed_entry_row_and_file_and_masks_secrets() {
        let mut before = Snapshot::default();
        before.preferences.insert(
            "settings".into(),
            [("dark_mode".to_string(), "false".to_string())].into(),
        );
        before.tables.insert(
            "orders.db/orders".into(),
            Table {
                rows: 1,
                small: Some([("1".to_string(), "1|tea|1".to_string())].into()),
            },
        );
        before.files.insert(
            "files/a.txt".into(),
            File {
                size: 7,
                modified: 1,
            },
        );
        let mut after = before.clone();
        let p = after.preferences.get_mut("settings").unwrap();
        p.insert("dark_mode".into(), "true".into());
        p.insert(
            "auth_token".into(),
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiI0MiJ9.c2ln".into(),
        );
        let t = after.tables.get_mut("orders.db/orders").unwrap();
        t.rows = 2;
        t.small
            .as_mut()
            .unwrap()
            .insert("2".into(), "2|tea|2".into());
        after.files.insert(
            "files/b.txt".into(),
            File {
                size: 7,
                modified: 2,
            },
        );
        after.files.remove("files/a.txt");
        assert_eq!(
            diff(&before, &after),
            [
                "pref settings auth_token: added •••(42)",
                "pref settings dark_mode: false -> true",
                "row orders.db/orders: 1 -> 2 rows, added 2|tea|2",
                "file files/a.txt: removed",
                "file files/b.txt: added (7 B)",
            ]
        );
        assert!(diff(&after, &after).is_empty());
    }
}
