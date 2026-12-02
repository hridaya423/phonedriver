//! The links an app answers and the components with an intent filter, out of `dumpsys package <package>` (decision
//! D456). The resolver tables list each filter with the component it belongs to and its actions, categories,
//! schemes, authorities and paths.

use phonedriver_core::routes::{Component, Exported, Link, Path, Routes};

const TABLES: &[(&str, Component)] = &[
    ("Activity Resolver Table:", Component::Activity),
    ("Receiver Resolver Table:", Component::Receiver),
    ("Service Resolver Table:", Component::Service),
    ("Provider Resolver Table:", Component::Provider),
];

#[derive(Default)]
struct Filter {
    component: Option<(Component, String)>,
    actions: Vec<String>,
    categories: Vec<String>,
    schemes: Vec<String>,
    hosts: Vec<String>,
    paths: Vec<Path>,
}

fn quoted(line: &str, key: &str) -> Option<String> {
    let rest = line.trim().strip_prefix(key)?.trim_start();
    let rest = rest.strip_prefix('"')?;
    Some(rest[..rest.find('"')?].to_string())
}

/// The component a filter line names: `4f3a1b2 dev.example/.MainActivity filter 9c8d7e6`, or, before Android 10,
/// `4f3a1b2 Activity{7d8e9f0 dev.example/.MainActivity} filter 9c8d7e6`.
fn component_of(line: &str) -> Option<String> {
    if !line.contains(" filter ") {
        return None;
    }
    line.split_whitespace()
        .find(|w| w.contains('/') && !w.starts_with('"'))
        .map(|w| w.trim_end_matches('}').to_string())
}

fn links(filter: &Filter, package: &str, out: &mut Vec<Link>) {
    let Some((Component::Activity, name)) = &filter.component else {
        return;
    };
    if !filter
        .actions
        .iter()
        .any(|a| a == "android.intent.action.VIEW")
    {
        return;
    }
    let activity = name.strip_prefix(&format!("{package}/")).unwrap_or(name);
    for scheme in &filter.schemes {
        let hosts: Vec<Option<&String>> = if filter.hosts.is_empty() {
            vec![None]
        } else {
            filter.hosts.iter().map(Some).collect()
        };
        let paths = if filter.paths.is_empty() {
            vec![Path::Any]
        } else {
            filter.paths.clone()
        };
        for host in &hosts {
            for path in &paths {
                let link = Link {
                    scheme: scheme.clone(),
                    host: host.map(|h| h.trim_start_matches("*.").to_string()),
                    path: path.clone(),
                    activity: activity.to_string(),
                };
                if !out.contains(&link) {
                    out.push(link);
                }
            }
        }
    }
}

pub fn parse(dump: &str, package: &str) -> Routes {
    let mut routes = Routes::default();
    let mut kind: Option<Component> = None;
    let mut filter = Filter::default();
    let finish = |filter: &mut Filter, routes: &mut Routes| {
        let done = std::mem::take(filter);
        links(&done, package, &mut routes.links);
        if let Some((component, name)) = done.component {
            let has_answers = !done.actions.is_empty();
            let browsable_link = !done.schemes.is_empty();
            if has_answers
                && !(browsable_link
                    && component == Component::Activity
                    && done.actions == ["android.intent.action.VIEW"])
            {
                let name = name.clone();
                match routes
                    .exported
                    .iter_mut()
                    .find(|e| e.component == component && e.name == name)
                {
                    Some(e) => {
                        for a in done.actions {
                            if !e.answers.contains(&a) {
                                e.answers.push(a);
                            }
                        }
                    }
                    None => routes.exported.push(Exported {
                        component,
                        name,
                        answers: done.actions,
                    }),
                }
            }
        }
    };
    for line in dump.lines() {
        let trimmed = line.trim();
        if let Some((_, c)) = TABLES.iter().find(|(h, _)| trimmed == *h) {
            finish(&mut filter, &mut routes);
            kind = Some(*c);
            continue;
        }
        if !line.starts_with(' ') && !trimmed.is_empty() {
            finish(&mut filter, &mut routes);
            kind = None;
            continue;
        }
        let Some(kind) = kind else { continue };
        let entry = component_of(trimmed);
        let is_entry = entry.is_some();
        if is_entry {
            finish(&mut filter, &mut routes);
            filter.component = entry.map(|name| (kind, name));
        } else if let Some(a) = quoted(trimmed, "Action:") {
            filter.actions.push(a);
        } else if let Some(c) = quoted(trimmed, "Category:") {
            filter.categories.push(c);
        } else if let Some(s) = quoted(trimmed, "Scheme:") {
            filter.schemes.push(s);
        } else if let Some(h) = quoted(trimmed, "Authority:") {
            filter.hosts.push(h);
        } else if let Some(p) = quoted(trimmed, "PathPrefix:") {
            filter.paths.push(Path::Prefix(p));
        } else if let Some(p) = quoted(trimmed, "PathPattern:") {
            filter.paths.push(Path::Pattern(p));
        } else if let Some(p) = quoted(trimmed, "PathAdvancedPattern:") {
            filter.paths.push(Path::Pattern(p));
        } else if let Some(p) = quoted(trimmed, "Path:") {
            filter.paths.push(Path::Exact(p));
        }
    }
    finish(&mut filter, &mut routes);
    routes
}

#[cfg(test)]
mod tests {
    use super::*;

    const DUMP: &str = "Activity Resolver Table:
  Schemes:
      dev.example:
        4f3a1b2 dev.example/.MainActivity filter 9c8d7e6
          Action: \"android.intent.action.VIEW\"
          Category: \"android.intent.category.DEFAULT\"
          Category: \"android.intent.category.BROWSABLE\"
          Scheme: \"dev.example\"
          Authority: \"list\": -1
          Authority: \"tab\": -1
  Non-Data Actions:
      android.intent.action.MAIN:
        4f3a1b2 dev.example/.MainActivity filter 1a2b3c4
          Action: \"android.intent.action.MAIN\"
          Category: \"android.intent.category.LAUNCHER\"
";

    #[test]
    fn a_view_filter_gives_a_link_per_authority_and_a_main_filter_an_entry() {
        let r = parse(DUMP, "dev.example");
        let addresses: Vec<String> = r.links.iter().map(Link::address).collect();
        assert_eq!(addresses, ["dev.example://list/*", "dev.example://tab/*"]);
        assert_eq!(r.links[0].activity, ".MainActivity");
        assert_eq!(r.exported.len(), 1);
        assert_eq!(r.exported[0].answers, ["android.intent.action.MAIN"]);
    }
}
