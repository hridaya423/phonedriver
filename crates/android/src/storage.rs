//! What an app keeps on disk, read in its own folder as its own user (decision D454): preference files, files, and
//! SQLite tables where the device has `sqlite3`. Nothing is copied to this computer: the output of a few commands
//! is read in memory.

use std::collections::BTreeMap;

use phonedriver_core::error::Error;
use phonedriver_core::storage::{
    File, Snapshot, own_tables, parse_preferences, parse_tables, plain_name, table_statements,
};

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

fn database_command(db: &str, tables: &[String]) -> String {
    let mut args = vec![format!("sqlite3 -separator \"|\" {db}")];
    args.extend(
        table_statements(tables)
            .iter()
            .map(|statement| format!("\"{statement}\"")),
    );
    args.join(" ")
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
        if !have_sqlite || !plain_name(db.trim_start_matches("databases/").trim_end_matches(".db"))
        {
            snapshot.unread_databases.insert(db);
            continue;
        }
        let names = run(format!("sqlite3 {db} .tables")).await?;
        let tables = own_tables(&names);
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
    fn no_command_holds_a_single_quote_so_run_as_can_wrap_it() {
        assert!(!FILES.contains('\''));
        assert!(!PREFERENCES.contains('\''));
        assert!(!DATABASES.contains('\''));
        assert!(!database_command("databases/a.db", &["t".into()]).contains('\''));
    }
}
