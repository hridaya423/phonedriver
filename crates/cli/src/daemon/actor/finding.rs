use super::*;

/// Packages of one maker share most of their text, so a typo in a package is a few letters, not a third of it.
pub(super) const PACKAGE_WITHIN: f32 = 0.1;

/// The names a phone's own app of one kind goes by. An agent writes the name its last phone had: in 4 of 10 unseen jobs
/// the first call asked for "Photos" or "Chrome" on a phone whose app is Gallery or another browser.
const APP_KINDS: [&[&str]; 13] = [
    &["photos", "gallery"],
    &["chrome", "safari", "browser", "internet"],
    &["files", "file manager", "file explorer"],
    &["messages", "messaging", "sms"],
    &["phone", "dialer"],
    &["contacts", "people"],
    &["mail", "email"],
    &["maps"],
    &["music", "spotify", "vlc"],
    &["calculator"],
    &["calendar"],
    &["clock"],
    &[
        "notes",
        "note",
        "notepad",
        "memo",
        "keep",
        "evernote",
        "onenote",
        "notion",
        "obsidian",
        "joplin",
        "simplenote",
        "notesnook",
        "quillpad",
        "notally",
        "markor",
    ],
];

fn plain(name: &str) -> String {
    name.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty() && !["google", "samsung", "app", "my"].contains(w))
        .collect::<Vec<_>>()
        .join(" ")
}

fn kind_of(query: &str) -> Option<&'static [&'static str]> {
    let asked = plain(query);
    let is = |k: &&[&str]| {
        k.iter()
            .any(|n| asked == *n || asked.strip_suffix(" player") == Some(n))
            || !asked.is_empty() && asked.split(' ').all(|w| k.contains(&w))
    };
    APP_KINDS.iter().find(|k| is(k)).copied()
}

/// The kind `query` names when it is one whose things a person keeps in any app of it, and looking for one there sends
/// nothing to anybody.
pub(super) fn sought_in(query: &str) -> Option<&'static [&'static str]> {
    kind_of(query).filter(|k| ["notes", "photos", "files", "music"].contains(&k[0]))
}

/// The installed apps that do what the app `query` names does on another phone.
pub(super) fn same_kind<'a>(installed: &'a [App], query: &str) -> Vec<&'a App> {
    let Some(kind) = kind_of(query) else {
        return Vec::new();
    };
    installed
        .iter()
        .filter(|a| {
            let name = format!(" {} ", plain(&a.name));
            kind.iter().any(|n| name.contains(&format!(" {n} ")))
        })
        .collect()
}

/// An app by package, then by name in any case, then by a name that contains the text; a close misspelling is `NotFound`
/// with the names it might have meant.
pub(super) fn find_app<'a>(installed: &'a [App], query: &str) -> Result<&'a App, Error> {
    let q = query.to_lowercase();
    let steps: [fn(&App, &str, &str) -> bool; 4] = [
        |a, query, _| a.id.0 == query,
        |a, _, q| a.name.to_lowercase() == q,
        |a, _, q| {
            let closed = |s: &str| s.to_lowercase().replace([' ', '-'], "");
            closed(&a.name) == closed(q)
        },
        |a, _, q| a.name.to_lowercase().contains(q),
    ];
    // Any app can take a package's name as its own, so such a query finds that package or nothing (decision D993).
    let by_name = !reads_as_package(query);
    for step in steps.into_iter().take(if by_name { 4 } else { 1 }) {
        let hits: Vec<&App> = installed.iter().filter(|a| step(a, query, &q)).collect();
        match hits.as_slice() {
            [] => {}
            [one] => return Ok(one),
            many => {
                return Err(Error::Ambiguous {
                    query: query.to_string(),
                    matches: many
                        .iter()
                        .map(|a| format!("{} ({})", a.name, a.id.0))
                        .collect(),
                });
            }
        }
    }
    if by_name && let Some(app) = named_inside(installed, query) {
        return Ok(app);
    }
    let words = |s: &str| -> Vec<String> {
        s.to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.chars().count() >= 3)
            .map(str::to_string)
            .collect()
    };
    let wanted = words(query);
    let package_shaped = query.contains('.') && !query.contains(char::is_whitespace);
    let apps = installed;
    let mut close: Vec<(f32, &App)> = installed
        .iter()
        .map(|a| {
            if package_shaped {
                let d = normalized_distance(query, &a.id.0);
                return (if d <= PACKAGE_WITHIN { d } else { 1.0 }, a);
            }
            let shares = words(&a.name).iter().any(|w| wanted.contains(w));
            let d = normalized_distance(query, &a.name);
            (if shares { d.min(SUGGEST_WITHIN) } else { d }, a)
        })
        .filter(|(d, _)| *d <= SUGGEST_WITHIN)
        .collect();
    close.sort_by(|a, b| a.0.total_cmp(&b.0));
    let installed: Vec<String> =
        if close.is_empty() && !package_shaped && installed.len() <= NO_APP_LIST {
            let mut all: Vec<&App> = installed.iter().collect();
            all.sort_by_key(|a| (a.system, a.name.to_lowercase()));
            let more = all.len().saturating_sub(NO_APP_SHOWN);
            let mut names: Vec<String> = all
                .into_iter()
                .take(NO_APP_SHOWN)
                .map(|a| a.name.clone())
                .collect();
            if more > 0 {
                names.push(format!("and {more} more (`phonedriver apps` lists them)"));
            }
            names
        } else {
            Vec::new()
        };
    let mut like: Vec<&App> = close.into_iter().map(|(_, a)| a).collect();
    if like.is_empty() {
        like = same_kind(apps, query);
    }
    Err(Error::NoApp {
        query: query.to_string(),
        similar: like
            .into_iter()
            .take(5)
            .map(|a| format!("{} ({})", a.name, a.id.0))
            .collect(),
        installed,
    })
}

/// Agents name an app with its maker in front ("Google Play Store" for Play Store, "Google Chrome" for Chrome). An
/// installed name that ends the query in whole words wins, the longest first; "Google Maps" does not open Google.
pub(super) fn named_inside<'a>(installed: &'a [App], query: &str) -> Option<&'a App> {
    let words = |s: &str| -> Vec<String> {
        s.to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(str::to_string)
            .collect()
    };
    let q = words(query);
    let mut best: Vec<(usize, &App)> = Vec::new();
    for a in installed {
        let name = words(&a.name);
        if name.is_empty() || name.len() >= q.len() || !q.ends_with(&name) {
            continue;
        }
        match best.first() {
            Some((n, _)) if *n > name.len() => {}
            Some((n, _)) if *n == name.len() => best.push((name.len(), a)),
            _ => best = vec![(name.len(), a)],
        }
    }
    match best.as_slice() {
        [(_, one)] => Some(one),
        _ => None,
    }
}

pub(super) fn describe(target: &Target) -> String {
    match target {
        Target::Text { text, .. }
        | Target::Id {
            text: Some(text), ..
        } => format!("\"{text}\""),
        Target::Id { id, .. } => id.clone(),
        Target::Ref { r#ref } => format!("@{}", r#ref),
        Target::Point { point } => format!("{},{}", point.x, point.y),
    }
}

/// `@e6 button "Display & touch" "Dark theme, font size"` becomes `@e6 "Display & touch"`.
pub(super) fn short(line: &str) -> String {
    let mut parts = line.splitn(3, ' ');
    let r = parts.next().unwrap_or_default();
    parts.next();
    match parts.next() {
        Some(rest) => match first_quoted(rest) {
            Some(q) => format!("{r} {q}"),
            None => r.to_string(),
        },
        None => r.to_string(),
    }
}

pub(super) fn first_quoted(s: &str) -> Option<String> {
    let rest = s.strip_prefix('"')?;
    let mut out = String::from("\"");
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        out.push(c);
        match c {
            '\\' => out.extend(chars.next()),
            '"' => return Some(out),
            _ => {}
        }
    }
    None
}
