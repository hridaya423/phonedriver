//! The files of the shared folders a pull may read, from `find` and `stat` (decision D129).

use phonedriver_core::files::{Entry, Listing, PULL_FROM, shared};

/// The device's clock in seconds, then one line a file: when it was written, its size, its path. `folder` is what
/// `files::folder` made, so it holds no quote. A folder that is not there prints nothing.
pub fn command(folder: Option<&str>) -> String {
    let roots: Vec<String> = match folder {
        Some(folder) => vec![format!("'/sdcard/{folder}'")],
        None => PULL_FROM.iter().map(|f| format!("'/sdcard/{f}'")).collect(),
    };
    format!(
        "date +%s; find {} -type f ! -path '*/.*' -exec stat -c '%Y %s %n' {{}} + 2>/dev/null",
        roots.join(" ")
    )
}

/// The files the command printed. A file a pull would refuse (`files::name`) is left out, since it could not be
/// asked for, and counted.
pub fn parse(out: &str) -> Option<Listing> {
    let mut lines = out.lines();
    let now = lines.next()?.trim().parse().ok()?;
    let mut unnamed = 0;
    let files = lines
        .filter_map(|line| {
            let mut parts = line.splitn(3, ' ');
            let modified = parts.next()?.parse().ok()?;
            let bytes = parts.next()?.parse().ok()?;
            let Ok(path) = shared(parts.next()?) else {
                unnamed += 1;
                return None;
            };
            Some(Entry {
                path: path.strip_prefix("/sdcard/")?.to_string(),
                bytes,
                modified,
            })
        })
        .collect();
    Some(Listing {
        now,
        files,
        unnamed,
    })
}
