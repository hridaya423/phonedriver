use super::*;
use serde::{Deserialize, Serialize};

const CASES: &str = "src/daemon/guard/cases.json";

#[derive(Deserialize, Serialize)]
struct Case {
    label: String,
    category: Option<String>,
}

fn answer(label: &str) -> Option<String> {
    classify(Role::Button, label).map(|c| c.name().to_string())
}

#[test]
fn the_site_playground_answers_as_the_guard_does() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(CASES);
    let mut cases: Vec<Case> =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    if std::env::var_os("PD_WRITE_GUARD_CASES").is_some() {
        for c in &mut cases {
            c.category = answer(&c.label);
        }
        std::fs::write(&path, serde_json::to_string_pretty(&cases).unwrap() + "\n").unwrap();
    }
    let wrong: Vec<_> = cases
        .iter()
        .filter(|c| answer(&c.label) != c.category)
        .map(|c| (&c.label, &c.category, answer(&c.label)))
        .collect();
    assert!(
        wrong.is_empty(),
        "cases.json is stale, run this test with PD_WRITE_GUARD_CASES=1 and check site: {wrong:?}"
    );
}
