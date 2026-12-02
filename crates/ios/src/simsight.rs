//! What a Simulator's app shows of itself on this Mac: the links its `Info.plist` declares and what its data folder
//! holds (decisions D595 to D599). Both are read where they are; nothing is copied.

use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};

use phonedriver_core::error::Error;
use phonedriver_core::routes::{Link, Path as RoutePath, Routes};
use phonedriver_core::storage::{File, Snapshot, own_tables, parse_tables, table_statements};

fn failed(what: &str, e: impl std::fmt::Display) -> Error {
    Error::Transport {
        detail: format!("{what}: {e}"),
    }
}

/// The routes of the app in the bundle folder `bundle`.
pub fn routes(bundle: &Path) -> Result<Routes, Error> {
    let info = plist::Value::from_file(bundle.join("Info.plist"))
        .map_err(|e| failed("the app's Info.plist could not be read", e))?;
    Ok(Routes {
        links: url_links(&info),
        exported: Vec::new(),
    })
}

/// What the data folder `data` holds, its databases read with this Mac's `sqlite3`.
pub async fn storage(data: PathBuf) -> Result<Snapshot, Error> {
    let folder = data.clone();
    let (mut snapshot, databases) = tokio::task::spawn_blocking(move || read_folder(&folder))
        .await
        .map_err(|e| failed("the app's data folder could not be read", e))?
        .map_err(|e| failed("the app's data folder could not be read", e))?;
    for db in databases {
        let path = data.join(&db);
        let listing = sqlite(&path, &[".tables".to_string()]).await?;
        let tables = own_tables(&listing);
        if tables.is_empty() {
            continue;
        }
        let out = sqlite(&path, &table_statements(&tables)).await?;
        snapshot.tables.extend(parse_tables(&db, &out));
    }
    Ok(snapshot)
}

async fn sqlite(db: &Path, statements: &[String]) -> Result<String, Error> {
    let out = tokio::process::Command::new("/usr/bin/sqlite3")
        .args(["-readonly", "-separator", "|"])
        .arg(db)
        .args(statements)
        .output()
        .await
        .map_err(|e| failed("sqlite3 did not run", e))?;
    if !out.status.success() {
        return Err(failed(
            "sqlite3 could not read a database",
            String::from_utf8_lossy(&out.stderr).trim(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The links an app's `Info.plist` declares: each URL scheme, which takes any address of that scheme.
pub fn url_links(info: &plist::Value) -> Vec<Link> {
    let types = info
        .as_dictionary()
        .and_then(|d| d.get("CFBundleURLTypes"))
        .and_then(plist::Value::as_array);
    types
        .into_iter()
        .flatten()
        .filter_map(plist::Value::as_dictionary)
        .flat_map(|t| {
            let name = t
                .get("CFBundleURLName")
                .and_then(plist::Value::as_string)
                .unwrap_or_default();
            t.get("CFBundleURLSchemes")
                .and_then(plist::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(plist::Value::as_string)
                .map(move |scheme| Link {
                    scheme: scheme.to_string(),
                    host: None,
                    path: RoutePath::Any,
                    activity: name.to_string(),
                })
        })
        .collect()
}

/// An app's data folder: its preferences and files, and the paths of its SQLite databases, whose tables are read
/// apart. Caches and temporary files, which an app empties by itself, are left out.
pub fn read_folder(data: &Path) -> std::io::Result<(Snapshot, BTreeSet<String>)> {
    let mut snapshot = Snapshot::default();
    let mut databases = BTreeSet::new();
    let mut folders = vec![data.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder)? {
            let path = entry?.path();
            let Ok(relative) = path.strip_prefix(data) else {
                continue;
            };
            let name = relative
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            if LEFT_OUT.contains(&name.as_str()) {
                continue;
            }
            // An app removes files while they are read; one that is gone is not part of the picture.
            let Ok(about) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if about.is_dir() {
                folders.push(path);
                continue;
            }
            if !about.is_file() {
                continue;
            }
            if let Some(domain) = name
                .strip_prefix("Library/Preferences/")
                .and_then(|n| n.strip_suffix(".plist"))
                && let Ok(value) = plist::Value::from_file(&path)
                && let Some(entries) = value.as_dictionary()
            {
                let entries = entries.iter().map(|(k, v)| (k.clone(), text(v))).collect();
                snapshot.preferences.insert(domain.to_string(), entries);
                continue;
            }
            if is_database(&path) {
                databases.insert(name.clone());
            }
            let modified = about
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_millis() as u64);
            snapshot.files.insert(
                name,
                File {
                    size: about.len(),
                    modified,
                },
            );
        }
    }
    snapshot.files.retain(|name, _| {
        !databases.iter().any(|db| {
            name.strip_prefix(db.as_str())
                .is_some_and(|rest| ["", "-wal", "-shm", "-journal"].contains(&rest))
        })
    });
    Ok((snapshot, databases))
}

const LEFT_OUT: [&str; 4] = [
    "Library/Caches",
    "tmp",
    "SystemData",
    ".com.apple.mobile_container_manager.metadata.plist",
];

fn is_database(path: &Path) -> bool {
    let mut head = [0u8; 16];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut head))
        .is_ok()
        && &head == b"SQLite format 3\0"
}

/// A preference's value as one line of text.
fn text(value: &plist::Value) -> String {
    match value {
        plist::Value::String(s) => s.clone(),
        plist::Value::Boolean(b) => b.to_string(),
        plist::Value::Integer(i) => i.to_string(),
        plist::Value::Real(r) => r.to_string(),
        plist::Value::Data(d) => format!("<{} bytes>", d.len()),
        plist::Value::Date(d) => d.to_xml_format(),
        plist::Value::Array(a) => a.iter().map(text).collect::<Vec<_>>().join(","),
        plist::Value::Dictionary(d) => d
            .iter()
            .map(|(k, v)| format!("{k}={}", text(v)))
            .collect::<Vec<_>>()
            .join(","),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn xml(body: &str) -> plist::Value {
        let text = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\">{body}</plist>"
        );
        plist::Value::from_reader_xml(text.as_bytes()).unwrap()
    }

    #[test]
    fn each_url_scheme_of_the_info_plist_is_a_link() {
        let info = xml(
            "<dict><key>CFBundleURLTypes</key><array><dict><key>CFBundleURLName</key><string>dev.example</string><key>CFBundleURLSchemes</key><array><string>putb</string><string>putb-alt</string></array></dict><dict><key>CFBundleURLSchemes</key><array><string>fb123</string></array></dict></array></dict>",
        );
        let found: Vec<(String, String)> = url_links(&info)
            .iter()
            .map(|l| (l.address(), l.activity.clone()))
            .collect();
        assert_eq!(
            found,
            [
                ("putb://*".to_string(), "dev.example".to_string()),
                ("putb-alt://*".to_string(), "dev.example".to_string()),
                ("fb123://*".to_string(), String::new()),
            ]
        );
        assert!(url_links(&xml("<dict/>")).is_empty());
    }

    #[test]
    fn a_data_folder_gives_its_preferences_files_and_databases_and_leaves_caches_out() {
        let root = tempfile::tempdir().unwrap();
        let put = |name: &str, bytes: &[u8]| {
            let path = root.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        };
        put(
            "Library/Preferences/dev.example.plist",
            b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict><key>dark</key><true/><key>count</key><integer>3</integer><key>name</key><string>Ada</string><key>list</key><array><string>a</string><string>b</string></array><key>blob</key><data>AAECAw==</data></dict></plist>",
        );
        put("Documents/receipt.txt", b"thanks\n");
        put("Documents/orders.db", b"SQLite format 3\0rest of the page");
        put("Documents/orders.db-wal", b"wal");
        put("Documents/orders.db-shm", b"shm");
        put("Library/Caches/x", b"x");
        put("tmp/y", b"y");
        put("SystemData/z", b"z");
        put(".com.apple.mobile_container_manager.metadata.plist", b"m");
        let (snapshot, databases) = read_folder(root.path()).unwrap();
        let prefs = &snapshot.preferences["dev.example"];
        assert_eq!(prefs["dark"], "true");
        assert_eq!(prefs["count"], "3");
        assert_eq!(prefs["name"], "Ada");
        assert_eq!(prefs["list"], "a,b");
        assert_eq!(prefs["blob"], "<4 bytes>");
        assert_eq!(
            snapshot.files.keys().collect::<Vec<_>>(),
            ["Documents/receipt.txt"]
        );
        assert_eq!(snapshot.files["Documents/receipt.txt"].size, 7);
        assert_eq!(
            databases.into_iter().collect::<Vec<_>>(),
            ["Documents/orders.db"]
        );
    }
}
