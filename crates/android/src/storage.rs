//! What an app keeps on disk, read in its own folder as its own user (decision D454): preference files, files, and
//! SQLite tables where the device has `sqlite3`. Nothing is copied to this computer: the output of a few commands
//! is read in memory.

use std::collections::BTreeMap;

use phonedriver_core::error::Error;
use phonedriver_core::storage::{File, SMALL_TABLE, Snapshot, Table, parse_preferences};

use crate::adb::Adb;
use crate::appdata::way;

type Result<T> = std::result::Result<T, Error>;

/// The files of the folder, with size and modification time, leaving out the caches an app empties by itself. No
/// single quote may appear in a command: `run-as` wraps it in a pair.
const FILES: &str = "find . -type f ! -path \"./cache/*\" ! -path \"./code_cache/*\" -exec stat -c \"%s %Y %n\" {} +";
const PREFERENCES: &str =
    "for f in shared_prefs/*.xml; do if [ -f \"$f\" ]; then echo \"--- $f\"; cat \"$f\"; fi; done";
const DATABASES: &str = "for f in databases/*; do case \"$f\" in *-journal|*-wal|*-shm) ;; *) if [ -f \"$f\" ]; then echo \"$f\"; fi;; esac; done";

pub fn parse_files(out: &str) -> BTreeMap<String, File> {
    out.lines()
        .filter_map(|l| {
            let mut parts = l.trim().splitn(3, ' ');
            let size = parts.next()?.parse().ok()?;
            let modified = parts.next()?.parse().ok()?;
            let name = parts.next()?.trim_start_matches("./").to_string();
            Some((name, File { size, modified }))
        })
        .collect()
}

pub fn parse_preference_files(out: &str) -> BTreeMap<String, BTreeMap<String, String>> {
    let mut files = BTreeMap::new();
    for chunk in out.split("--- ").skip(1) {
        let Some((name, body)) = chunk.split_once('\n') else {
            continue;
        };
        let name = name
            .trim()
            .trim_start_matches("shared_prefs/")
            .trim_end_matches(".xml")
            .to_string();
        files.insert(name, parse_preferences(body));
    }
    files
}

/// A table name that can go into a command without quoting.
fn plain(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn database_command(db: &str, tables: &[String]) -> String {
    let mut args = vec![format!("sqlite3 -separator \"|\" {db}")];
    for t in tables {
        args.push(format!("\".print T {t}\""));
        args.push(format!("\"select count(*) from {t}\""));
        args.push(format!("\"select * from {t} limit {}\"", SMALL_TABLE + 1));
        args.push("\".print END\"".to_string());
    }
    args.join(" ")
}

/// The tables of one database from the output of [`database_command`], by `<db>/<table>`.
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

pub async fn read(adb: &Adb, serial: &str, package: &str) -> Result<Snapshot> {
    let way = way(adb, serial, package).await?;
    let run = |command: String| async move {
        let out = adb.shell(serial, &way.wrap(package, &command)).await?;
        Ok::<String, Error>(out.stdout_text())
    };
    let mut snapshot = Snapshot {
        files: parse_files(&run(FILES.to_string()).await?),
        preferences: parse_preference_files(&run(PREFERENCES.to_string()).await?),
        ..Snapshot::default()
    };
    snapshot
        .files
        .retain(|name, _| !name.starts_with("shared_prefs/"));
    let databases: Vec<String> = run(DATABASES.to_string())
        .await?
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    if databases.is_empty() {
        return Ok(snapshot);
    }
    let have_sqlite = adb
        .shell(serial, "command -v sqlite3")
        .await?
        .stdout_text()
        .contains("sqlite3");
    for db in databases {
        if !have_sqlite || !plain(db.trim_start_matches("databases/").trim_end_matches(".db")) {
            snapshot.unread_databases.insert(db);
            continue;
        }
        let names = run(format!("sqlite3 {db} .tables")).await?;
        let tables: Vec<String> = names
            .split_whitespace()
            .filter(|t| plain(t) && *t != "android_metadata" && *t != "room_master_table")
            .map(str::to_string)
            .collect();
        if tables.is_empty() {
            continue;
        }
        let out = run(database_command(&db, &tables)).await?;
        snapshot.tables.extend(parse_tables(&db, &out));
        snapshot
            .files
            .retain(|name, _| !(name == &db || name.starts_with(&format!("{db}-"))));
    }
    Ok(snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_read_with_their_size_and_time_and_a_name_with_a_space_is_whole() {
        let f = parse_files(
            "7 1700000000 ./files/receipt-1.txt\n120 1700000100 ./files/my note.txt\nnoise\n",
        );
        assert_eq!(
            f["files/receipt-1.txt"],
            File {
                size: 7,
                modified: 1_700_000_000
            }
        );
        assert_eq!(f["files/my note.txt"].size, 120);
        assert_eq!(f.len(), 2);
    }

    #[test]
    fn preference_files_are_split_at_their_marks() {
        let out = "--- shared_prefs/settings.xml\n<map><boolean name=\"dark_mode\" value=\"true\" /></map>\n--- shared_prefs/other.xml\n<map><int name=\"n\" value=\"3\" /></map>\n";
        let p = parse_preference_files(out);
        assert_eq!(p["settings"]["dark_mode"], "true");
        assert_eq!(p["other"]["n"], "3");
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
    fn no_command_holds_a_single_quote_so_run_as_can_wrap_it() {
        assert!(!FILES.contains('\''));
        assert!(!PREFERENCES.contains('\''));
        assert!(!DATABASES.contains('\''));
        assert!(!database_command("databases/a.db", &["t".into()]).contains('\''));
    }
}
