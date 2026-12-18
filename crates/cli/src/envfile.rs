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
