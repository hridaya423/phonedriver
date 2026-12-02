//! The `.env` file beside a saved run (decision D466): one `key=value` a line, blank lines and `#` lines ignored.

use std::path::{Path, PathBuf};

use phonedriver_core::env;

/// The file a run keeps its environment in: its name with the extension `.env`.
pub fn beside(steps: &Path) -> PathBuf {
    steps.with_extension("env")
}

/// The pairs of `file`, each checked.
pub fn read(file: &Path) -> Result<Vec<(String, String)>, String> {
    let text = std::fs::read_to_string(file)
        .map_err(|e| format!("cannot read {}: {e}", file.display()))?;
    let mut pairs: Vec<(String, String)> = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = env::parse(line)
            .map_err(|why| format!("line {} of {}: {why}", i + 1, file.display()))?;
        pairs.retain(|(k, _)| *k != key);
        pairs.push((key, value));
    }
    Ok(pairs)
}

pub fn write(file: &Path, pairs: &[(String, String)]) -> Result<(), String> {
    let text: String = pairs.iter().map(|(k, v)| format!("{k}={v}\n")).collect();
    std::fs::write(file, text).map_err(|e| format!("cannot write {}: {e}", file.display()))
}

/// A file and the pairs in it.
pub type Chosen = (PathBuf, Vec<(String, String)>);

/// What a replay of `steps` pins: the file `--env` names, else the one beside the steps, unless `--no-env`.
/// Answers the file and its pairs; `None` when there is no file or no pairs in it.
pub fn chosen(steps: &Path, named: Option<&Path>, off: bool) -> Result<Option<Chosen>, String> {
    if off {
        return Ok(None);
    }
    let file = match named {
        Some(f) => f.to_path_buf(),
        None => {
            let beside = beside(steps);
            if !beside.is_file() {
                return Ok(None);
            }
            beside
        }
    };
    let pairs = read(&file)?;
    Ok((!pairs.is_empty()).then_some((file, pairs)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_one_pair_a_line_and_the_last_of_a_key_wins() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("checkout.env");
        std::fs::write(
            &file,
            "# german, dark\nlocale=de_DE\n\ntheme=dark\nlocale=fr-FR\n",
        )
        .unwrap();
        assert_eq!(
            read(&file).unwrap(),
            [
                ("theme".to_string(), "dark".to_string()),
                ("locale".to_string(), "fr-FR".to_string())
            ]
        );
    }

    #[test]
    fn a_bad_line_names_its_file_and_line() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.env");
        std::fs::write(&file, "theme=dark\nclock=13\n").unwrap();
        let why = read(&file).unwrap_err();
        assert!(
            why.contains("line 2 of") && why.contains("12 or 24"),
            "{why}"
        );
    }

    #[test]
    fn the_file_beside_the_steps_is_found_unless_it_is_turned_off_or_another_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let steps = dir.path().join("run.steps");
        assert_eq!(chosen(&steps, None, false).unwrap(), None);
        std::fs::write(dir.path().join("run.env"), "theme=dark\n").unwrap();
        let (file, pairs) = chosen(&steps, None, false).unwrap().unwrap();
        assert_eq!(file, dir.path().join("run.env"));
        assert_eq!(pairs, [("theme".to_string(), "dark".to_string())]);
        assert_eq!(chosen(&steps, None, true).unwrap(), None);
        let other = dir.path().join("other.env");
        std::fs::write(&other, "clock=24\n").unwrap();
        assert_eq!(
            chosen(&steps, Some(&other), false).unwrap().unwrap().0,
            other
        );
        assert!(chosen(&steps, Some(&dir.path().join("none.env")), false).is_err());
    }
}
