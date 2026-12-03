//! What `beam` reads from the device it takes from (decisions D712, D716, D801, D815). What holds text given with `secret` is
//! never handed back: the reply says `secret` instead, so none of it can reach the other device.

use phonedriver_core::raw::{IOS_VALUE_UNITS, RawNode};

use super::*;
use crate::wire::{BeamRead, BeamReadParams};

const SAFARI: &str = "com.apple.mobilesafari";
// Safari's identifiers on the iOS 26.5 Simulator. Its labels follow the Simulator's language; these do not.
const OPEN_FIELD: &str = "URL";
const BAR: &str = "TabBarItemTitle";
const CLOSE: &str = "CancelBarItemButton";
const OPENS_WITHIN: Duration = Duration::from_secs(4);
const CLOSES_WITHIN: Duration = Duration::from_secs(3);
// Seen on the iOS 26.5 Simulator: Close does nothing while the field still rises. Sent 0 to 0.3 s after the tap on
// the bar returned it was dropped in 12 of 12 tries, at 0.45 s in 3 of 4, and at 0.7 s in 0 of 4.
const CLOSE_AGAIN: Duration = Duration::from_millis(600);
// Seen on the iOS 27.0 Simulator: a tap on the bar sent within about half a second of the field closing, as a second
// `beam` at once sends it, was dropped in 3 rounds of 3, and the bar stood as before.
const TAP_AGAIN: Duration = Duration::from_secs(1);
const BAR_STEP: Duration = Duration::from_millis(50);
const OTHERS: &str = "`beam` also takes `clipboard` or `screenshot`";

fn node<'a>(tree: &'a RawTree, id: &str) -> Option<&'a RawNode> {
    tree.nodes.iter().find(|n| {
        n.resource_id.as_deref() == Some(id) && n.flags.contains(NodeFlags::VISIBLE_TO_USER)
    })
}

/// What Safari's open field holds, and whether iOS cut it.
fn address_in(tree: &RawTree) -> Option<(String, bool)> {
    let field = node(tree, OPEN_FIELD)?;
    // Safari starts the text of its closed bar with a left-to-right mark.
    let url = field.value.as_deref()?.trim_start_matches('\u{200e}');
    Some((url.to_string(), field.flags.contains(NodeFlags::CUT_VALUE)))
}

/// The address of `field` as a web address: Safari's open field shows `localhost:8765/form` for
/// `http://localhost:8765/form` (iOS 26.5 Simulator, decision D966), where it shows `https://` in full. Words without a
/// host's shape, such as a search, are left as they are.
fn with_scheme(field: String) -> String {
    let end = field.find(['/', '?', '#']).unwrap_or(field.len());
    let (host, rest) = field.split_at(end);
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => {
            (name, true)
        }
        _ => (host, false),
    };
    let label = |l: &str| !l.is_empty() && l.chars().all(|c| c.is_alphanumeric() || c == '-');
    let local = name == "localhost" || name.ends_with(".localhost");
    let dotted = name.contains('.') && name.split('.').all(label);
    if !field.contains(char::is_whitespace) && (local || dotted && (port || !rest.is_empty())) {
        format!("http://{field}")
    } else {
        field
    }
}

/// What Safari's open field held. Of a value that may have been cut nothing is handed on: its end is unknown, and a
/// secret that the cut split would pass the check for the whole of it.
fn safaris((url, cut): (String, bool), opened: bool) -> Value {
    if cut || url.encode_utf16().count() >= IOS_VALUE_UNITS {
        json!({"cut": true, "app": "Safari", "opened": opened})
    } else {
        json!({"url": with_scheme(url), "app": "Safari", "opened": opened})
    }
}

impl Actor {
    pub(super) async fn beam_read(
        &mut self,
        s: &mut Session,
        p: BeamReadParams,
    ) -> Result<Value, Error> {
        let held = |text: &str| self.secrets.masked(text) != text;
        match p.what {
            BeamRead::Screen => {
                let now = self.fresh(s).await?;
                let shown = now
                    .elements
                    .iter()
                    .flat_map(|e| [&e.label, &e.value, &e.hint])
                    .flatten()
                    .any(|t| self.secrets.masked(t) != *t);
                Ok(json!({"secret": shown}))
            }
            BeamRead::Clipboard => {
                self.need(
                    Capabilities::CLIPBOARD,
                    Op::Clipboard,
                    "this device has no clipboard access",
                )?;
                let text = self.device()?.clipboard(ClipboardOp::Get).await?;
                Ok(match text {
                    Some(text) if held(&text) => json!({"secret": true}),
                    text => json!({"text": text}),
                })
            }
            BeamRead::Url => {
                let read = if self.id.starts_with("sim:") {
                    self.safari_address().await
                } else if self.id.starts_with("ios:") {
                    // The tier with nothing installed opens no link, and its tree was not seen to name Safari's bar.
                    if !self
                        .device()?
                        .info()
                        .capabilities
                        .contains(Capabilities::OPEN_URL)
                    {
                        return Err(Error::Refused {
                            detail: format!(
                                "{} is driven with nothing installed, and `beam` reads Safari's address only through the runner. {OTHERS}",
                                self.id
                            ),
                        });
                    }
                    self.safari_address().await
                } else {
                    self.page_address().await
                };
                // `beam` takes no `--timeout`, which is what a timeout's own hint names.
                let read = read.map_err(|e| match e {
                    Error::Timeout { .. } => Error::Refused {
                        detail: format!(
                            "the address could not be read from {}: {e}. {OTHERS}",
                            self.id
                        ),
                    },
                    e => e,
                })?;
                Ok(match read["url"].as_str() {
                    Some(url) if self.secrets.masked(url) != url => {
                        json!({"secret": true, "opened": read["opened"]})
                    }
                    _ => read,
                })
            }
            BeamRead::Close => Ok(json!({"left_open": self.close_safaris_field().await?})),
        }
    }

    async fn page_address(&mut self) -> Result<Value, Error> {
        let device = self.device()?;
        let front = device.foreground().await?.ok_or_else(|| Error::Refused {
            detail: format!("no app is in front on {}: {OTHERS}", self.id),
        })?;
        match device.page(Some(&front)).await {
            Ok(page) => Ok(json!({"url": page.url, "app": front.0})),
            Err(Error::Refused { detail }) => Err(Error::Refused {
                detail: format!("{detail}; no other app tells which link it shows. {OTHERS}"),
            }),
            Err(e) => Err(e),
        }
    }

    /// Safari's bar holds the page's host alone. Tapped, it becomes a focused field with the whole address. These
    /// taps are a read: no step of them is kept.
    async fn safari_address(&mut self) -> Result<Value, Error> {
        let device = self.device()?;
        let refused = |detail: String| Error::Refused { detail };
        let mut tree = device.tree().await?;
        let front = tree
            .windows
            .iter()
            .find(|w| w.kind == "application")
            .and_then(|w| w.package.clone());
        if front.as_deref() != Some(SAFARI) {
            return Err(refused(format!(
                "Safari is not in front on {} ({} is), and no other app on iOS tells which link it shows. {OTHERS}",
                self.id,
                front.as_deref().unwrap_or("nothing")
            )));
        }
        if let Some(url) = address_in(&tree) {
            return Ok(safaris(url, false));
        }
        let began = Instant::now();
        let mut tapped: Option<(Role, Instant)> = None;
        let mut was = None;
        let url = loop {
            if let Some(url) = address_in(&tree) {
                break url;
            }
            // Seen on the iOS 26.5 Simulator: for about a second after a page in another language loads, a notice
            // (`Translation Available`) stands where the bar was, so a bar that is missing is waited for.
            if let Some(bar) = node(&tree, BAR) {
                // A bar Safari shrank while the page scrolled grows on the first tap; the field it grows into opens
                // on a second, sent once it has stopped moving.
                let ready = match tapped {
                    None => true,
                    Some((role, at)) => {
                        was == Some(bar.bounds) && (bar.role != role || at.elapsed() >= TAP_AGAIN)
                    }
                };
                was = Some(bar.bounds);
                if ready {
                    tapped = Some((bar.role, Instant::now()));
                    device
                        .gesture(gesture::tap(bar.bounds.center(), 1, None))
                        .await?;
                }
            }
            if began.elapsed() > OPENS_WITHIN {
                let seen = match tapped {
                    None => "shows no address bar",
                    Some(_) => "took the tap on its address bar and did not open it",
                };
                return Err(refused(format!(
                    "Safari on {} {seen} in {} s: a start page, a full-screen view or a dialog may be in front (`snapshot` shows it). {OTHERS}",
                    self.id,
                    OPENS_WITHIN.as_secs()
                )));
            }
            tokio::time::sleep(BAR_STEP).await;
            tree = device.tree().await?;
        };
        Ok(safaris(url, true))
    }

    /// Whether the field is still open when the wait for it ends.
    async fn close_safaris_field(&mut self) -> Result<bool, Error> {
        let device = self.device()?;
        let began = Instant::now();
        let mut sent: Option<Instant> = None;
        loop {
            let tree = device.tree().await?;
            if node(&tree, OPEN_FIELD).is_none() {
                return Ok(false);
            }
            if sent.is_none_or(|at| at.elapsed() >= CLOSE_AGAIN)
                && let Some(close) = node(&tree, CLOSE)
            {
                device
                    .gesture(gesture::tap(close.bounds.center(), 1, None))
                    .await?;
                sent = Some(Instant::now());
            }
            if began.elapsed() > CLOSES_WITHIN {
                return Ok(true);
            }
            tokio::time::sleep(BAR_STEP).await;
        }
    }
}
