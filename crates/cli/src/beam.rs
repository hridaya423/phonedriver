//! `phonedriver beam`: copies the address of the web page in front, the clipboard's text or a screenshot from one
//! device to another (decisions D711 to D718, D773, D789, D801, D815, D816). It reads from one device and writes to the other through the calls
//! the daemon already serves.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use serde_json::{Value, json};

use crate::client::{Client, Failure};
use crate::wire::ScreenshotResult;

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub enum Kind {
    Url,
    Clipboard,
    Screenshot,
}

pub struct Ends<'a> {
    pub from: &'a str,
    pub to: &'a str,
    pub share: bool,
}

fn refused<T>(why: String) -> Result<T, Failure> {
    Err(Failure::Local(why))
}

fn on(device: &str, share: bool, mut params: Value) -> Value {
    params["device"] = json!(device);
    if share {
        params["share"] = json!(true);
    }
    params
}

async fn resolved(client: &mut Client, given: &str) -> Result<String, Failure> {
    let reply = client.call("device", json!({"device": given})).await?;
    let id = reply["device"].as_str().unwrap_or(given).to_string();
    if id.contains('/') {
        return refused(format!(
            "`beam` takes no farm host's device, and {given} is {id}"
        ));
    }
    Ok(id)
}

pub async fn run(
    client: &mut Client,
    ends: Ends<'_>,
    kind: Kind,
    json_out: bool,
) -> Result<String, Failure> {
    let from = resolved(client, ends.from).await?;
    let to = resolved(client, ends.to).await?;
    if from == to {
        return refused(format!(
            "--from and --to name the same device ({from}): `devices` lists the others"
        ));
    }
    let ends = Ends {
        from: &from,
        to: &to,
        share: ends.share,
    };
    let (mut reply, mut line) = match kind {
        Kind::Url => url(client, &ends).await?,
        Kind::Clipboard => clipboard(client, &ends).await?,
        Kind::Screenshot => screenshot(client, &ends).await?,
    };
    if !json_out {
        return Ok(line);
    }
    reply["from"] = json!(from);
    reply["to"] = json!(to);
    line.clear();
    Ok(reply.to_string())
}

fn is_web(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    (lower.starts_with("http://") || lower.starts_with("https://"))
        && !url.chars().any(char::is_whitespace)
}

async fn read(client: &mut Client, ends: &Ends<'_>, what: &str) -> Result<Value, Failure> {
    client
        .call(
            "beam_read",
            on(ends.from, ends.share, json!({"what": what})),
        )
        .await
}

/// Reads the address and opens it on the other device. The field Safari showed it in is closed meanwhile, on a
/// connection of its own, and the reply waits for both.
async fn url(client: &mut Client, ends: &Ends<'_>) -> Result<(Value, String), Failure> {
    let mut beside = client.beside().await?;
    let found = read(client, ends, "url").await?;
    if found["opened"] != true {
        return carry(client, ends, &found).await;
    }
    let (sent, left) = tokio::join!(
        carry(client, ends, &found),
        read(&mut beside, ends, "close")
    );
    let from = ends.from;
    let hint = if left.is_ok_and(|r| r["left_open"] == false) {
        String::new()
    } else {
        format!(
            "\nhint: Safari's address field is still open on {from}: `tap \"Close\" --device {from}`"
        )
    };
    match sent {
        Ok((reply, line)) => Ok((reply, line + &hint)),
        Err(Failure::Local(why)) => Err(Failure::Local(why + &hint)),
        Err(e) => Err(e),
    }
}

async fn carry(
    client: &mut Client,
    ends: &Ends<'_>,
    found: &Value,
) -> Result<(Value, String), Failure> {
    let Ends { from, to, share } = *ends;
    if found["cut"] == true {
        return refused(format!(
            "the address in Safari on {from} is 512 characters or more, and iOS hands over only the first 512 of a field's text: `beam` cannot read it whole or check it for text given with --secret, so it carries none of it. To carry it whole, copy it in Safari first (hold the address bar, `Copy`): `beam` also takes `clipboard` or `screenshot`"
        ));
    }
    if found["secret"] == true {
        return refused(format!(
            "the address on {from} holds text given with --secret, so `beam` does not carry it"
        ));
    }
    let address = found["url"].as_str().unwrap_or_default();
    if !is_web(address) {
        return refused(format!(
            "{from} shows `{address}`, which is not a web address (http or https). `beam` also takes `clipboard` or `screenshot`"
        ));
    }
    let app = found["app"].as_str().unwrap_or_default();
    let done = client
        .call(
            "act",
            on(
                to,
                share,
                json!({"action": {"kind": "open", "url": address, "app": null}, "settle": false}),
            ),
        )
        .await?;
    let mut line = format!("ok beamed url {address} · {from} ({app}) → {to}");
    if let Some((_, after)) = done["summary"]
        .as_str()
        .and_then(|s| s.split_once(", but "))
    {
        line.push_str(&format!(", but {after}"));
    }
    Ok((json!({"kind": "url", "url": address, "app": app}), line))
}

async fn clipboard(client: &mut Client, ends: &Ends<'_>) -> Result<(Value, String), Failure> {
    let Ends { from, to, share } = *ends;
    let found = read(client, ends, "clipboard").await?;
    if found["secret"] == true {
        return refused(format!(
            "the clipboard on {from} holds text given with --secret, so `beam` does not carry it"
        ));
    }
    let Some(text) = found["text"].as_str().filter(|t| !t.is_empty()) else {
        return refused(format!(
            "the clipboard on {from} holds no text, so there is nothing to beam: `beam` carries clipboard text only"
        ));
    };
    let length = text.chars().count();
    client
        .call("clipboard", on(to, share, json!({"set": text})))
        .await?;
    Ok((
        json!({"kind": "clipboard", "characters": length}),
        format!(
            "ok beamed the clipboard ({}) · {from} → {to}",
            phonedriver_core::render::plural(length as u64, "character")
        ),
    ))
}

/// Why `to` takes no picture, before anything is read.
fn takes_no_picture(from: &str, to: &str) -> Option<String> {
    if to.starts_with("sim:") {
        // Seen on a new iOS 26.5 Simulator, Xcode 27, 2026-12-02, as on 2026-11-25, and on an iOS 27.0 one.
        return Some(format!(
            "a screenshot cannot be put on {to}: `xcrun simctl addmedia` fails on the iOS 26.5 and 27.0 Simulators (PHPhotosErrorDomain 3301), and phonedriver has no other way into its photos. `screenshot shot.png --device {from}` saves it on this computer"
        ));
    }
    if to.starts_with("ios:") {
        return Some(format!(
            "a screenshot cannot be put on {to}: phonedriver has no way into an iPhone's photos or Files (`files push` takes neither). `screenshot shot.png --device {from}` saves it on this computer"
        ));
    }
    if to.starts_with("android:") && !to.starts_with("android:emulator-") {
        return Some(format!(
            "a file put on a person's phone needs their approval, which `beam` does not ask for, so it puts no screenshot on {to}: save it with `screenshot` and send it with `files push`"
        ));
    }
    None
}

async fn screenshot(client: &mut Client, ends: &Ends<'_>) -> Result<(Value, String), Failure> {
    let Ends { from, to, share } = *ends;
    if let Some(why) = takes_no_picture(from, to) {
        return refused(why);
    }
    let shows_secret = || {
        refused(format!(
            "the screen of {from} shows text given with --secret, so `beam` does not copy its picture"
        ))
    };
    if read(client, ends, "screen").await?["secret"] == true {
        return shows_secret();
    }
    let reply = client
        .call(
            "screenshot",
            on(from, share, json!({"marks": false, "inline": true})),
        )
        .await?;
    if read(client, ends, "screen").await?["secret"] == true {
        return shows_secret();
    }
    let shot: ScreenshotResult = serde_json::from_value(reply)
        .map_err(|e| Failure::Local(format!("the daemon sent a bad screenshot: {e}")))?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(shot.data_b64.unwrap_or_default())
        .map_err(|e| Failure::Local(format!("the daemon sent bad image data: {e}")))?;
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let name = format!("beam-{at}.png");
    let folder = crate::daemon::socket::home()
        .join("tmp")
        .join(format!("beam-{}-{at}", std::process::id()));
    let sent = push(client, ends, &folder, &name, &bytes).await;
    let _ = std::fs::remove_dir_all(&folder);
    let path = sent?;
    Ok((
        json!({"kind": "screenshot", "width": shot.width, "height": shot.height,
               "bytes": bytes.len(), "device_path": path}),
        format!(
            "ok beamed a screenshot {}x{} ({} KB) · {from} → {to}:{path}",
            shot.width,
            shot.height,
            bytes.len().div_ceil(1024)
        ),
    ))
}

/// Writes the picture to a folder of its own, which is the one folder that push may read, and hands it to `files`.
async fn push(
    client: &mut Client,
    ends: &Ends<'_>,
    folder: &Path,
    name: &str,
    bytes: &[u8],
) -> Result<String, Failure> {
    crate::private::dir(folder)
        .and_then(|()| crate::private::write(&folder.join(name), bytes))
        .map_err(|e| Failure::Local(format!("cannot write the picture on this computer: {e}")))?;
    let done = client
        .call(
            "files",
            on(
                ends.to,
                ends.share,
                json!({"folder": folder, "push": name, "to": "photos", "unsaved": true}),
            ),
        )
        .await?;
    done["device_path"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| Failure::Local("the device did not say where the picture went".into()))
}
