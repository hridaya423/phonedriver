//! The daemon's human token: what a connection presents to act as the person on the live page (decision D1160).

use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::Value;

/// The methods only the person on the live page may call: a hand on the phone, and an answer to the guard.
pub const ONLY_THE_PERSON: &[&str] = &["takeover", "person", "approval_answer"];

/// Where `phonedriver live` reads the token of the daemon of `home`.
pub fn file(home: &Path) -> PathBuf {
    home.join("human.token")
}

pub fn mint() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("the operating system's random source");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Writes `token` readable by this account only. A file left from another daemon is removed first, so its mode or a
/// link put in its place is never reused.
pub fn keep(home: &Path, token: &str) -> std::io::Result<()> {
    crate::private::dir(home)?;
    let path = file(home);
    match std::fs::remove_file(&path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    crate::private::options()
        .write(true)
        .create_new(true)
        .open(&path)?
        .write_all(token.as_bytes())
}

pub fn same(given: &str, token: &str) -> bool {
    given.len() == token.len()
        && given
            .bytes()
            .zip(token.bytes())
            .fold(0u8, |d, (x, y)| d | (x ^ y))
            == 0
}

/// Takes `human` out of a request's params and says whether it was this daemon's token.
pub fn presented(params: &mut Value, token: &str) -> bool {
    params
        .as_object_mut()
        .and_then(|p| p.remove("human"))
        .is_some_and(|given| given.as_str().is_some_and(|g| same(g, token)))
}

/// Whether a request is one only the person may make: `resume` counts when it says it comes from the page.
pub fn only_the_person(method: &str, params: &Value) -> bool {
    ONLY_THE_PERSON.contains(&method) || (method == "resume" && params["how"] == "page")
}

/// An approval without its id, for a watcher that is not the person's page: it can show the question, not answer it.
pub fn unanswerable(event: &mut Value) {
    if event["kind"] == "approval"
        && let Some(o) = event.as_object_mut()
    {
        o.remove("id");
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn only_this_daemons_token_is_the_person_and_it_never_stays_in_the_params() {
        let token = mint();
        assert_eq!(token.len(), 64);
        assert_ne!(token, mint());
        let mut p = json!({"device": "fake:1", "human": token.clone()});
        assert!(presented(&mut p, &token));
        assert_eq!(p, json!({"device": "fake:1"}));
        for wrong in [json!(true), json!("00"), json!(mint()), json!(null)] {
            let mut p = json!({"human": wrong});
            assert!(!presented(&mut p, &token), "{wrong}");
            assert_eq!(p, json!({}));
        }
        assert!(!presented(&mut json!({}), &token));
    }

    #[test]
    fn a_page_resume_is_the_persons_and_an_agents_is_not() {
        assert!(only_the_person("resume", &json!({"how": "page"})));
        for how in ["agent", "terminal", "mcp"] {
            assert!(!only_the_person("resume", &json!({"how": how})));
        }
        for m in ONLY_THE_PERSON {
            assert!(only_the_person(m, &json!({})));
        }
        assert!(!only_the_person("stop", &json!({})));
    }

    #[cfg(unix)]
    #[test]
    fn the_token_file_is_this_accounts_alone_and_a_new_daemon_replaces_it() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        std::fs::write(file(home.path()), "old").unwrap();
        std::fs::set_permissions(file(home.path()), std::fs::Permissions::from_mode(0o644))
            .unwrap();
        keep(home.path(), "new").unwrap();
        assert_eq!(std::fs::read_to_string(file(home.path())).unwrap(), "new");
        let mode = std::fs::metadata(file(home.path()))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        let fresh = home.path().join("new-home");
        keep(&fresh, "first").unwrap();
        let mode = std::fs::metadata(&fresh).unwrap().permissions().mode();
        assert_eq!(
            mode & 0o777,
            0o700,
            "a home made for the token is this account's alone"
        );
    }
}
