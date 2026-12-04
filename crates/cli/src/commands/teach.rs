use super::*;

pub(super) fn steps_file(file: &std::path::Path) -> PathBuf {
    if file.extension().is_none() && !file.exists() {
        file.with_extension("steps")
    } else {
        file.to_path_buf()
    }
}

/// Refuses a file that cannot be written before anything is watched, so that a session is not lost at its end.
pub(super) fn writable(file: &std::path::Path) -> Result<(), Failure> {
    let dir = file
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    let tried = if file.is_dir() {
        Err(std::io::Error::other("it is a folder"))
    } else {
        std::fs::create_dir_all(dir).and_then(|()| tempfile::tempfile_in(dir).map(drop))
    };
    tried.map_err(|e| Failure::Local(format!("cannot write {}: {e}", file.display())))
}

/// `teach`: watches the device until Enter, `teach --stop` or the live page ends it, printing each step as the
/// daemon reads it, then saves the steps as `save` would, ending with the landmark of the screen it ended on.
/// What `teach --stop` says. The shell that began the teaching saves the file and counts more than the touches: the
/// launch `--app` adds, and the landing check.
pub(super) fn stopped_words(taught: u64) -> String {
    format!(
        "ok stopped the teaching · {} taught; the shell that began it saves them, and counts the app's launch and the landing check as steps too",
        plural(taught, "step")
    )
}

pub(super) async fn teach(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
    file: PathBuf,
    app: Option<String>,
    json_out: bool,
) -> Result<String, Failure> {
    writable(&file)?;
    let mut steps = Vec::new();
    if let Some(app) = &app {
        client.call("teach", with(json!({"check": true}))).await?;
        steps = launched(client, with, app).await?;
    }
    let r = watched(client, with, json_out).await?;
    steps.extend(r["steps"].as_array().cloned().unwrap_or_default());
    save_taught(client, with, &file, steps, &r, json_out).await
}

/// Opens `app` on its first screen and answers the step that did, for a flow to start with.
pub(super) async fn launched(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
    app: &str,
) -> Result<Vec<Value>, Failure> {
    client.call("journal", with(json!({}))).await?;
    client
        .call(
            "act",
            with(json!({"action": {"kind": "launch", "app": app, "restart": true}})),
        )
        .await?;
    let r = client.call("journal", with(json!({}))).await?;
    Ok(r["steps"].as_array().cloned().unwrap_or_default())
}

/// Makes the `teach` call and prints its lines until Enter, Ctrl-C, another shell's `--stop` or the live page ends
/// it. Ctrl-C throws the teaching away.
pub(super) async fn watched(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
    json_out: bool,
) -> Result<Value, Failure> {
    use std::io::{IsTerminal, Write};
    let mut watcher = Client::connect_as(client.session().to_string(), "teach").await?;
    let by_terminal = std::io::stdin().is_terminal();
    let (enter_tx, mut enter) = tokio::sync::mpsc::unbounded_channel::<()>();
    if by_terminal {
        std::thread::spawn(move || {
            let mut line = String::new();
            if std::io::stdin().read_line(&mut line).is_ok_and(|n| n > 0) {
                let _ = enter_tx.send(());
            }
        });
    }
    let ends = if by_terminal {
        "do it on the phone, then press Enter here".to_string()
    } else {
        "do it on the phone; `phonedriver teach --stop` ends it".to_string()
    };
    let print = |line: &str| {
        let mut out: Box<dyn Write> = if json_out {
            Box::new(std::io::stderr().lock())
        } else {
            Box::new(std::io::stdout().lock())
        };
        let _ = if line.starts_with("watching ") {
            writeln!(out, "{line} · {ends}")
        } else {
            writeln!(out, "{line}")
        };
        let _ = out.flush();
    };
    let call = watcher.call_with("teach", with(json!({})), print);
    tokio::pin!(call);
    let mut stopping = false;
    loop {
        tokio::select! {
            r = &mut call => return r,
            Some(()) = enter.recv(), if !stopping => {
                stopping = true;
                client.call("teach", with(json!({"stop": true}))).await?;
            }
            Ok(()) = tokio::signal::ctrl_c(), if !stopping => {
                stopping = true;
                client.call("teach", with(json!({"stop": true, "discard": true}))).await?;
            }
        }
    }
}

/// Writes what `teach` answered as `save` would: the secrets named, the landmark of the screen it ended on last.
/// Shared by the command line and the live page's teach button.
pub(crate) async fn save_taught(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
    file: &std::path::Path,
    mut steps: Vec<Value>,
    r: &Value,
    json_out: bool,
) -> Result<String, Failure> {
    let file = file.to_path_buf();
    let unmapped = r["unmapped"].as_u64().unwrap_or(0);
    let left = if unmapped > 0 {
        format!(" · {} not saved", plural(unmapped, "touch"))
    } else {
        String::new()
    };
    let ended = r["ended"]
        .as_str()
        .map(|why| format!(" · ended by itself: {why}"))
        .unwrap_or_default();
    if steps.is_empty() {
        return Err(Failure::Local(format!(
            "nothing was taught: no touch became a step{left}{ended} ({} was not written)",
            file.display()
        )));
    }
    name_secrets(&mut steps);
    let done = steps.len();
    let before = r["before"].as_array().map(Vec::as_slice);
    let landmark = match paths::named(&file) {
        Some((app, _)) => Some(arrival(client, with, &file, &app, &steps, before).await?),
        None => {
            let screen = client
                .call("snapshot", with(json!({"elements": true})))
                .await?;
            paths::landmark_after(
                screen["elements"].as_array().map_or(&[][..], Vec::as_slice),
                before,
            )
        }
    };
    let lands = landmark.as_ref().and_then(paths::lands_on).map_or_else(
        || ", no text on the last screen to land on".to_string(),
        |text| format!(", lands on {text}"),
    );
    steps.extend(landmark);
    if let Some(dir) = file.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)
            .map_err(|e| Failure::Local(format!("cannot write {}: {e}", file.display())))?;
    }
    store_steps(&file, &steps)
        .map_err(|e| Failure::Local(format!("cannot write {}: {e}", file.display())))?;
    if json_out {
        return Ok(json!({"path": file, "steps": done, "unmapped": unmapped}).to_string());
    }
    Ok(format!(
        "ok saved {} ({}{lands}){left}{ended}",
        file.display(),
        plural(done as u64, "step")
    ))
}

/// Writes steps as `save` does, one JSON object a line.
pub(crate) fn store_steps(file: &std::path::Path, steps: &[Value]) -> std::io::Result<()> {
    let text: String = steps.iter().map(|s| format!("{s}\n")).collect();
    stage(file, text.as_bytes())
}

/// Writes `bytes` to `file` through a new file of a random name beside it, so a crash leaves the old file whole and no
/// path that someone else put beside it (a link, a file of theirs) is followed or replaced (decision D105).
pub(super) fn stage(file: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let dir = file
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    let mut staged = tempfile::Builder::new()
        .prefix(".phonedriver-")
        .suffix(".steps")
        .tempfile_in(dir)?;
    staged.write_all(bytes)?;
    staged.persist(file).map(drop).map_err(|e| e.error)
}
