//! `simio`: one finger's touches on a Simulator through its own HID port, not XCTest (decision D93), and its screen
//! as it is drawn. A tap through the runner took 330 ms of XCTest's event synthesis (iPhone 17 Simulator, iOS 26.5);
//! through the HID port it takes a few milliseconds. The helper is compiled from `ios-runner/SimIO/simio.m` with
//! Xcode's clang on first use.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use phonedriver_core::device::{Key, TextInput, TimedPoint};
use phonedriver_core::element::{Element, ElementState};
use phonedriver_core::error::{Error, Op};
use phonedriver_core::geometry::{Point, Rect};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

const SOURCE: &str = include_str!("../../../ios-runner/SimIO/simio.m");
const JSON_M: &str = include_str!("../../../ios-runner/Runner/Json.m");
const JSON_H: &str = include_str!("../../../ios-runner/Runner/Json.h");

pub type Result<T> = std::result::Result<T, Error>;

/// SimulatorKit's words when the HID client's device has gone (Xcode 27).
const LOST_DEVICE: &str = "Mach port invalid";

pub struct SimIo {
    home: PathBuf,
    udid: String,
    child: Child,
    stdin: ChildStdin,
    stdout: Lines<BufReader<ChildStdout>>,
    sent: u64,
    /// The screen in points and its scale, as the helper read them from the device type.
    pub screen: ScreenSize,
    /// `Err` with the reason when the accessibility translator is missing a class or a selector in this system.
    pub translator: std::result::Result<(), String>,
    /// The device type's product family (1 iPhone, 2 iPad), when it says.
    pub family: Option<u64>,
    /// The device type's `HomeButtonType` (2: no Home button, a home indicator instead), when it says.
    pub home_button: Option<u64>,
    /// Whether this SimulatorKit and CoreSimulator support HID keyboard input with a hardware keyboard toggle.
    pub keyboard: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenSize {
    pub w: f32,
    pub h: f32,
    pub scale: f32,
}

fn hash() -> String {
    let mut sources = Sha256::new();
    for part in [SOURCE, JSON_M, JSON_H] {
        sources.update(part.as_bytes());
    }
    sources.finalize()[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn failed(detail: String) -> Error {
    Error::Transport { detail }
}

/// Compiles the helper once per source hash under `<home>/simio/<hash>`, removing the builds of other sources.
async fn build(home: &Path) -> Result<PathBuf> {
    static BUILDING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one_at_a_time = BUILDING.lock().await;
    let hash = hash();
    let root = home.join("simio");
    let dir = root.join(&hash);
    let exe = dir.join("simio");
    if exe.is_file() {
        return Ok(exe);
    }
    std::fs::create_dir_all(&dir)
        .and_then(|()| std::fs::write(dir.join("simio.m"), SOURCE))
        .and_then(|()| std::fs::write(dir.join("Json.m"), JSON_M))
        .and_then(|()| std::fs::write(dir.join("Json.h"), JSON_H))
        .map_err(|e| failed(format!("cannot write {}: {e}", dir.display())))?;
    let out = Command::new("xcrun")
        .args(["clang", "-O2", "-fobjc-arc", "-framework", "Foundation"])
        .args(["-framework", "CoreGraphics", "-framework", "IOSurface"])
        .args(["-framework", "ImageIO"])
        .args(["simio.m", "Json.m", "-o", "simio.part"])
        .current_dir(&dir)
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| failed(format!("cannot run xcrun clang: {e}")))?;
    if !out.status.success() {
        return Err(failed(format!(
            "xcrun clang could not build simio: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    std::fs::rename(dir.join("simio.part"), &exe)
        .map_err(|e| failed(format!("cannot keep {}: {e}", exe.display())))?;
    for entry in std::fs::read_dir(&root).into_iter().flatten().flatten() {
        if entry.file_name() != hash.as_str() {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
    Ok(exe)
}

async fn developer_dir() -> Result<String> {
    let out = Command::new("xcode-select")
        .arg("-p")
        .output()
        .await
        .map_err(|e| failed(format!("cannot run xcode-select: {e}")))?;
    let dir = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if dir.is_empty() {
        return Err(failed("xcode-select names no developer directory".into()));
    }
    Ok(dir)
}

/// Builds the helper if needed and starts it on the Simulator `udid`, once it says it holds the device.
async fn spawn(
    home: &Path,
    udid: &str,
    mode: &[&str],
) -> Result<(Child, ChildStdin, Lines<BufReader<ChildStdout>>, Value)> {
    let exe = build(home).await?;
    let mut child = Command::new(exe);
    if let Some(set) = crate::simulator::set_of(udid) {
        child.env("SIMIO_DEVICE_SET", set);
    }
    let mut child = child
        .arg(udid)
        .arg(developer_dir().await?)
        .args(mode)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| failed(format!("cannot start simio: {e}")))?;
    let stdin = child.stdin.take().expect("piped stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("piped stdout")).lines();
    let ready = reply(&mut stdout).await?;
    Ok((child, stdin, stdout, ready))
}

async fn next_reply(stdout: &mut Lines<BufReader<ChildStdout>>) -> Result<Value> {
    let line = stdout
        .next_line()
        .await
        .map_err(|e| failed(format!("simio: {e}")))?
        .ok_or_else(|| failed("simio stopped".into()))?;
    serde_json::from_str(&line).map_err(|e| failed(format!("simio answered {line:?}: {e}")))
}

fn answered(reply: Value) -> Result<Value> {
    if reply["ok"] == true {
        Ok(reply)
    } else if reply["no_keyboard"] == true {
        Err(Error::Unsupported {
            op: Op::Key,
            reason: "simio HID keyboard is unavailable",
        })
    } else {
        Err(failed(format!(
            "simio: {}",
            reply["error"].as_str().unwrap_or("failed")
        )))
    }
}

async fn reply(stdout: &mut Lines<BufReader<ChildStdout>>) -> Result<Value> {
    answered(next_reply(stdout).await?)
}

/// The Simulator's screen as luma pictures, one each time its screen buffer is written.
pub struct Frames {
    _child: Child,
    stdout: Lines<BufReader<ChildStdout>>,
}

/// One picture: `width` by `height` luma samples, row by row.
pub struct Luma {
    pub width: u32,
    pub height: u32,
    pub y: Vec<u8>,
}

pub enum Seen {
    Picture(Luma),
    /// SpringBoard's lock state, first and on each change.
    Locked(bool),
}

impl Frames {
    /// Starts following the screen of `udid`, scaled to `pixels_per_point`.
    pub async fn start(home: &Path, udid: &str, pixels_per_point: f32) -> Result<Frames> {
        let (child, _, stdout, _) =
            spawn(home, udid, &["frames", &pixels_per_point.to_string()]).await?;
        Ok(Frames {
            _child: child,
            stdout,
        })
    }

    /// The next picture or lock state, or `None` once the helper has stopped (the Simulator shut down).
    pub async fn next(&mut self) -> Option<Seen> {
        loop {
            let line = self.stdout.next_line().await.ok()??;
            if let Some(seen) = parse(&line) {
                return Some(seen);
            }
        }
    }
}

fn parse(line: &str) -> Option<Seen> {
    use base64::Engine;
    let v: Value = serde_json::from_str(line).ok()?;
    if let Some(locked) = v["locked"].as_bool() {
        return Some(Seen::Locked(locked));
    }
    let (width, height) = (v["w"].as_u64()? as u32, v["h"].as_u64()? as u32);
    let y = base64::engine::general_purpose::STANDARD
        .decode(v["y"].as_str()?)
        .ok()?;
    (y.len() == (width * height) as usize).then_some(Seen::Picture(Luma { width, height, y }))
}

impl SimIo {
    /// Starts the touch helper on the Simulator `udid`.
    pub async fn start(home: &Path, udid: &str) -> Result<SimIo> {
        let (child, stdin, stdout, ready) = spawn(home, udid, &["touch"]).await?;
        let size = |k: &str| ready["screen"][k].as_f64().map(|v| v as f32);
        let screen = ScreenSize {
            w: size("w").unwrap_or_default(),
            h: size("h").unwrap_or_default(),
            scale: size("scale").unwrap_or_default(),
        };
        if screen.w <= 0.0 || screen.h <= 0.0 || screen.scale <= 0.0 {
            return Err(failed("simio did not say how large the screen is".into()));
        }
        let translator = if ready["axp"] == true {
            Ok(())
        } else {
            Err(ready["why"]
                .as_str()
                .unwrap_or("no reason given")
                .to_string())
        };
        Ok(SimIo {
            home: home.to_path_buf(),
            udid: udid.to_string(),
            child,
            stdin,
            stdout,
            sent: 0,
            screen,
            translator,
            family: ready["family"].as_u64(),
            home_button: ready["home_button"].as_u64(),
            keyboard: ready["keyboard"] == true,
        })
    }

    async fn restart(&mut self) -> Result<()> {
        let (child, stdin, stdout, ready) = spawn(&self.home, &self.udid, &["touch"]).await?;
        (self.child, self.stdin, self.stdout) = (child, stdin, stdout);
        self.keyboard = ready["keyboard"] == true;
        Ok(())
    }

    /// Sends a request and reads the reply that carries its id. A caller that gave up on an earlier request (its
    /// future was dropped after the write) left that reply in the pipe, and it is read past here.
    async fn ask(&mut self, mut request: Value) -> Result<Value> {
        // Seen with the helper killed under a running daemon (iOS 26.5 Simulator): every later tap and screenshot
        // answered `simio: Broken pipe` until the daemon stopped. Nothing has been sent yet (decision D752).
        if self.child.try_wait().is_ok_and(|exited| exited.is_some()) {
            self.restart().await?;
        }
        let began = std::time::Instant::now();
        let op = request["op"].as_str().unwrap_or_default().to_string();
        self.sent += 1;
        request["id"] = self.sent.into();
        let mut line = request.to_string();
        line.push('\n');
        self.stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|e| failed(format!("simio: {e}")))?;
        loop {
            let reply = next_reply(&mut self.stdout).await?;
            if reply["id"] == self.sent {
                crate::rax::log(format_args!(
                    "simio {op} {} ms",
                    began.elapsed().as_millis()
                ));
                return answered(reply);
            }
        }
    }

    /// The frontmost app's tree as the accessibility translator gives it (`simtree::translate` reads it).
    pub async fn tree(&mut self) -> Result<Value> {
        self.ask(json!({"op": "tree"})).await
    }

    /// The frontmost app as `{"app": {"bundle_id", "pid"}}`, read from its application element alone. A helper that
    /// does not know the op is asked for a tree, which carries the same `app`.
    pub async fn front(&mut self) -> Result<Value> {
        match self.ask(json!({"op": "front"})).await {
            Err(Error::Transport { detail }) if detail.ends_with("unknown op front") => {
                self.tree().await
            }
            r => r,
        }
    }

    /// Sets `value` on the text field `app` shows where `field` was read (decision D625); `false` when no field of
    /// that app was set.
    pub async fn set_value(&mut self, app: &str, field: &Element, value: &str) -> Result<bool> {
        let r = field.bounds;
        let mut request = json!({
            "op": "set_value",
            "app": app,
            "value": value,
            "frame": [r.x, r.y, r.w, r.h],
            "secure": field.state.contains(ElementState::PASSWORD),
        });
        if let Some(id) = &field.id {
            request["identifier"] = id.as_str().into();
        }
        if let Some(name) = field.label.as_ref().or(field.hint.as_ref()) {
            request["label"] = name.as_str().into();
        }
        let r = self.ask(request).await?;
        if r["untold"] == true {
            return Err(Error::Unsupported {
                op: Op::Text,
                reason: "a multi-line text view does not tell its app about a value set on it",
            });
        }
        Ok(r["took"] == true)
    }

    /// The card of the notification banner over the point, as the accessibility translator's hit test finds it;
    /// `None` when it finds none there.
    pub async fn banner(&mut self, at: Point) -> Result<Option<Rect>> {
        let r = self
            .ask(json!({"op": "banner", "x": at.x, "y": at.y}))
            .await?;
        let card = serde_json::from_value::<[f32; 4]>(r["frame"].clone());
        match (r["covered"].as_bool(), card) {
            (Some(false), _) => Ok(None),
            (Some(true), Ok([x, y, w, h])) => Ok(Some(Rect { x, y, w, h })),
            _ => Err(failed("simio: banner gave no answer".into())),
        }
    }

    /// The frame of the element the accessibility translator's hit test finds at the point, if it finds one.
    pub async fn hit(&mut self, at: Point) -> Result<Option<Rect>> {
        let r = self.ask(json!({"op": "hit", "x": at.x, "y": at.y})).await?;
        Ok(serde_json::from_value::<[f32; 4]>(r["frame"].clone())
            .ok()
            .map(|[x, y, w, h]| Rect { x, y, w, h }))
    }

    /// Where SpringBoard's status bar ends, in points from the top of the screen held upright, when the accessibility
    /// translator found any of its elements.
    pub async fn status_bar(&mut self) -> Result<Option<f32>> {
        let r = self.ask(json!({"op": "status_bar"})).await?;
        Ok(r["bottom"]
            .as_f64()
            .filter(|b| *b > 0.0 && r["items"].as_u64().is_some_and(|n| n > 0))
            .map(|b| b as f32))
    }

    /// Presses and releases the hardware button `name`: `home` or `lock`.
    pub async fn button(&mut self, name: &str) -> Result<()> {
        self.hid(json!({"op": "button", "name": name})).await
    }

    /// Sends a touch or a button press, through a new helper when the Simulator's HID client has lost its device.
    /// Observed on an iPhone 17 Pro Simulator (iOS 26.5) shut down and booted again while the daemon held it: the
    /// client simio made at start answered every touch and press "Mach port invalid, device disconnected" until simio
    /// was started again, and a new simio's touch reached the app (decision D247).
    async fn hid(&mut self, request: Value) -> Result<()> {
        match self.ask(request.clone()).await {
            Err(Error::Transport { detail }) if detail.contains(LOST_DEVICE) => {
                self.restart().await?;
                self.ask(request).await.map(|_| ())
            }
            r => r.map(|_| ()),
        }
    }

    /// The screen as a PNG at one pixel per point: its width, height and bytes.
    pub async fn screenshot(&mut self) -> Result<(u32, u32, Vec<u8>)> {
        use base64::Engine;
        let r = self.ask(json!({"op": "screenshot"})).await?;
        let png = r["png_b64"]
            .as_str()
            .and_then(|s| base64::engine::general_purpose::STANDARD.decode(s).ok())
            .ok_or_else(|| failed("simio's screenshot is not base64".into()))?;
        Ok((
            r["w"].as_u64().unwrap_or_default() as u32,
            r["h"].as_u64().unwrap_or_default() as u32,
            png,
        ))
    }

    /// Presses `keys` in turn on the Simulator's HID keyboard (decision D1155). Only their usages go to the helper,
    /// over its stdin, and its reply never names them, so a secret typed here reaches no argument list or log. With
    /// `hold` the hardware keyboard stays attached for the next keys, so the software keyboard does not come back
    /// between the runs of one text (decision D1172).
    pub async fn keys(&mut self, keys: &[HidKey], hold: bool) -> Result<()> {
        let mut request = json!({"op": "keys", "keys": keys});
        if hold {
            request["hold"] = true.into();
        }
        self.hid(request).await
    }

    /// Detaches a hardware keyboard that `keys` with `hold` left attached.
    pub async fn release_keys(&mut self) -> Result<()> {
        self.hid(json!({"op": "release_keys"})).await
    }

    /// Plays one finger's path, in portrait points: down at the first point, through the others at their times, up
    /// at the last. With `rest` the list under the finger stops where the finger held still before the lift.
    pub async fn touch(&mut self, path: &[TimedPoint], rest: bool) -> Result<()> {
        self.hid(request(path, rest)).await
    }
}

/// A path whose points all share one time is a tap, and its lift is moved to [`crate::touch::TAP_HOLD_MS`]: a
/// `UISwitch` ignores a touch whose lift comes 0.1 ms after its press (iPhone 17 Simulator, iOS 26.5).
///
/// With `rest`, a point held where the one before it was is sent half a point off it, back and forth, as the runner
/// does ([`crate::map::STILL_WIGGLE`]). Sent at the same place, UIKit took it for no move and kept the velocity of
/// the last real one: the testbed's list went on 1,000 pt and more after a scroll held 150 ms before its lift, still
/// moving 2.4 s later, and stopped dead when the held points went back and forth (iPhone 17 Pro Simulator, iOS 26.5,
/// decision D300).
fn request(path: &[TimedPoint], rest: bool) -> Value {
    let tap = path.iter().all(|p| p.t_ms == path[0].t_ms);
    let mut held = 0u32;
    let mut points = Vec::with_capacity(path.len());
    for (i, p) in path.iter().enumerate() {
        let t_ms = if tap && i > 0 && i + 1 == path.len() {
            p.t_ms + crate::touch::TAP_HOLD_MS
        } else {
            p.t_ms
        };
        let mut y = p.at.y;
        if rest && i > 0 && path[i - 1].at == p.at && path[i - 1].t_ms < p.t_ms {
            held += 1;
            y += if held % 2 == 1 {
                crate::map::STILL_WIGGLE
            } else {
                -crate::map::STILL_WIGGLE
            };
        }
        points.push(json!({"x": p.at.x, "y": y, "t_ms": t_ms}));
    }
    json!({"op": "touch", "path": points})
}

/// A USB keyboard usage (page 7) and the modifiers held around it: [`SHIFT`], [`COMMAND`].
pub type HidKey = [u8; 2];
const SHIFT: u8 = 1;
const COMMAND: u8 = 2;

/// The most characters typed through the HID keyboard; longer text goes to the runner, whose text input is faster once
/// it runs. simio types about 24 ms a character (iOS 26.5 Simulator), so this is under 5 s.
pub const HID_TEXT_MAX: usize = 200;

/// The key of a US keyboard that types `c`, with Shift where it needs it.
fn key_of(c: char) -> Option<HidKey> {
    const DIGITS: &str = "1234567890";
    const SHIFTED_DIGITS: &str = "!@#$%^&*()";
    const PUNCTUATION: [(u8, char, char); 11] = [
        (0x2D, '-', '_'),
        (0x2E, '=', '+'),
        (0x2F, '[', '{'),
        (0x30, ']', '}'),
        (0x31, '\\', '|'),
        (0x33, ';', ':'),
        (0x34, '\'', '"'),
        (0x35, '`', '~'),
        (0x36, ',', '<'),
        (0x37, '.', '>'),
        (0x38, '/', '?'),
    ];
    Some(match c {
        'a'..='z' => [0x04 + (c as u8 - b'a'), 0],
        'A'..='Z' => [0x04 + (c as u8 - b'A'), SHIFT],
        '\n' | '\r' => [0x28, 0],
        '\u{1b}' => [0x29, 0],
        '\u{8}' => [0x2A, 0],
        '\t' => [0x2B, 0],
        ' ' => [0x2C, 0],
        _ => {
            if let Some(i) = DIGITS.find(c) {
                [0x1E + i as u8, 0]
            } else if let Some(i) = SHIFTED_DIGITS.find(c) {
                [0x1E + i as u8, SHIFT]
            } else {
                let &(usage, plain, _) = PUNCTUATION
                    .iter()
                    .find(|(_, plain, shifted)| c == *plain || c == *shifted)?;
                [usage, if c == plain { 0 } else { SHIFT }]
            }
        }
    })
}

/// The HID keys that type `t` exactly, or `None` when it goes to the runner instead: a set value, text longer than
/// [`HID_TEXT_MAX`], a character a US keyboard has no key for, or a quote or `--`, which smart punctuation turns into
/// curly quotes and a dash as they are typed (decision D93). A long run of erases selects all and erases once, as the
/// runner does.
pub fn keys_for(t: &TextInput) -> Option<Vec<HidKey>> {
    let text = match t {
        TextInput::Paste(text) | TextInput::PasteSecret(text) | TextInput::Keystrokes(text) => text,
        TextInput::SetValue(_) | TextInput::SetSecret(_) => return None,
    };
    if matches!(t, TextInput::Keystrokes(_))
        && text.len() > phonedriver_core::device::LONG_ERASE
        && text.bytes().all(|b| b == 8)
    {
        return Some(vec![[0x04, COMMAND], [0x2A, 0]]);
    }
    if text.chars().count() > HID_TEXT_MAX || text.contains(['\'', '"']) || text.contains("--") {
        return None;
    }
    text.chars().map(key_of).collect()
}

/// The HID key for `k`.
pub fn key_for(k: Key) -> HidKey {
    match k {
        Key::Enter => [0x28, 0],
        Key::Escape => [0x29, 0],
        Key::Backspace => [0x2A, 0],
        Key::Tab => [0x2B, 0],
        Key::ArrowRight => [0x4F, 0],
        Key::ArrowLeft => [0x50, 0],
        Key::ArrowDown => [0x51, 0],
        Key::ArrowUp => [0x52, 0],
    }
}

/// Puts `script` where the built helper of `home` is looked for.
#[cfg(all(test, target_os = "macos"))]
pub(crate) fn stand_in(home: &Path, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    let dir = home.join("simio").join(hash());
    std::fs::create_dir_all(&dir).unwrap();
    let exe = dir.join("simio");
    std::fs::write(&exe, script).unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn the_helper_builds_from_its_own_source_and_the_runner_s_json_file() {
        let home = tempfile::tempdir().unwrap();
        let exe = build(home.path()).await.unwrap();
        assert!(exe.is_file());
        assert!(exe.parent().unwrap().join("Json.m").is_file());
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_hid_client_that_lost_its_simulator_is_replaced_and_the_touch_sent_again() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("simio").join(hash());
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("simio");
        std::fs::write(
            &exe,
            r#"#!/bin/bash
starts=$(( $(cat "$(dirname "$0")/starts" 2>/dev/null || echo 0) + 1 ))
echo $starts > "$(dirname "$0")/starts"
echo '{"ok":true,"axp":true,"screen":{"w":402,"h":874,"scale":3}}'
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -E 's/.*"id":([0-9]+).*/\1/')
  if [ "$starts" = 1 ]; then
    echo "{\"id\":$id,\"ok\":false,\"error\":\"Mach port invalid, device disconnected\"}"
  else
    echo "{\"id\":$id,\"ok\":true}"
  fi
done
"#,
        )
        .unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let at = TimedPoint {
            at: Point { x: 10.0, y: 20.0 },
            t_ms: 0,
        };
        let mut io = SimIo::start(home.path(), "5579D6B5-9313-4094-ABE1-71415FFCB940")
            .await
            .unwrap();
        io.touch(&[at, at], false).await.unwrap();
        io.button("home").await.unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("starts")).unwrap().trim(),
            "2"
        );
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_helper_that_died_is_started_again_before_the_next_request() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("simio").join(hash());
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("simio");
        std::fs::write(
            &exe,
            r#"#!/bin/bash
starts=$(( $(cat "$(dirname "$0")/starts" 2>/dev/null || echo 0) + 1 ))
echo $starts > "$(dirname "$0")/starts"
echo '{"ok":true,"axp":true,"screen":{"w":402,"h":874,"scale":3}}'
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -E 's/.*"id":([0-9]+).*/\1/')
  echo "{\"id\":$id,\"ok\":true}"
  [ "$starts" = 1 ] && exit 0
done
"#,
        )
        .unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut io = SimIo::start(home.path(), "5579D6B5-9313-4094-ABE1-71415FFCB940")
            .await
            .unwrap();
        io.button("home").await.unwrap();
        io.child.wait().await.unwrap();
        io.button("home").await.unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("starts")).unwrap().trim(),
            "2"
        );
    }

    #[cfg(target_os = "macos")]
    async fn helper_answering(front: &str) -> (SimIo, tempfile::TempDir) {
        let home = tempfile::tempdir().unwrap();
        stand_in(
            home.path(),
            &r#"#!/bin/bash
echo '{"ok":true,"axp":true,"screen":{"w":402,"h":874,"scale":3}}'
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -E 's/.*"id":([0-9]+).*/\1/')
  op=$(printf '%s' "$line" | sed -E 's/.*"op":"([a-z_]+)".*/\1/')
  echo "$op" >> "$(dirname "$0")/ops"
  if [ "$op" = front ]; then
    FRONT
  else
    echo "{\"id\":$id,\"ok\":true,\"app\":{\"bundle_id\":\"from.the.tree\",\"pid\":9},\"nodes\":[]}"
  fi
done
"#
            .replace("FRONT", front),
        );
        let io = SimIo::start(home.path(), "5579D6B5-9313-4094-ABE1-71415FFCB940")
            .await
            .unwrap();
        (io, home)
    }

    #[cfg(target_os = "macos")]
    fn ops(home: &Path) -> Vec<String> {
        std::fs::read_to_string(home.join("simio").join(hash()).join("ops"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn the_app_in_front_is_asked_for_alone_and_through_a_tree_where_the_helper_cannot() {
        let (mut io, home) = helper_answering(
            r#"echo "{\"id\":$id,\"ok\":true,\"app\":{\"bundle_id\":\"com.apple.Preferences\",\"pid\":7}}""#,
        )
        .await;
        assert_eq!(
            io.front().await.unwrap()["app"]["bundle_id"],
            "com.apple.Preferences"
        );
        assert_eq!(ops(home.path()), ["front"]);

        let (mut io, home) =
            helper_answering(r#"echo "{\"id\":$id,\"ok\":false,\"error\":\"unknown op front\"}""#)
                .await;
        assert_eq!(
            io.front().await.unwrap()["app"]["bundle_id"],
            "from.the.tree"
        );
        assert_eq!(ops(home.path()), ["front", "tree"]);

        let (mut io, _home) = helper_answering(
            r#"echo "{\"id\":$id,\"ok\":false,\"error\":\"the Simulator reports no frontmost application\"}""#,
        )
        .await;
        assert!(io.front().await.is_err());
    }

    #[test]
    fn a_picture_and_a_lock_state_are_read_and_a_picture_whose_size_does_not_match_is_dropped() {
        let Some(Seen::Picture(luma)) = parse(r#"{"w":2,"h":2,"y":"AAECAw=="}"#) else {
            panic!("no picture");
        };
        assert_eq!((luma.width, luma.height, luma.y), (2, 2, vec![0, 1, 2, 3]));
        assert!(parse(r#"{"w":3,"h":2,"y":"AAECAw=="}"#).is_none());
        assert!(matches!(
            parse(r#"{"locked":true}"#),
            Some(Seen::Locked(true))
        ));
    }

    #[test]
    fn text_a_us_keyboard_types_becomes_its_keys_with_shift_where_it_needs_it() {
        let keys = keys_for(&TextInput::Keystrokes("aZ1!@ -_\n.?".into())).unwrap();
        assert_eq!(
            keys,
            [
                [0x04, 0],
                [0x1D, SHIFT],
                [0x1E, 0],
                [0x1E, SHIFT],
                [0x1F, SHIFT],
                [0x2C, 0],
                [0x2D, 0],
                [0x2D, SHIFT],
                [0x28, 0],
                [0x37, 0],
                [0x38, SHIFT],
            ]
        );
        assert_eq!(
            keys_for(&TextInput::Paste("Gary@Mail.com".into()))
                .unwrap()
                .len(),
            13
        );
        assert_eq!(key_for(Key::Enter), [0x28, 0]);
        assert_eq!(key_for(Key::Backspace), [0x2A, 0]);
    }

    #[test]
    fn text_smart_punctuation_would_change_or_no_key_types_goes_to_the_runner() {
        for text in [
            "it's",
            "say \"hi\"",
            "a -- b",
            "héllo",
            "👋",
            &"a".repeat(HID_TEXT_MAX + 1),
        ] {
            assert_eq!(
                keys_for(&TextInput::Keystrokes(text.into())),
                None,
                "{text}"
            );
        }
        assert_eq!(keys_for(&TextInput::SetValue("abc".into())), None);
        assert_eq!(keys_for(&TextInput::SetSecret("abc".into())), None);
        assert!(keys_for(&TextInput::Keystrokes("a-b".into())).is_some());
    }

    #[test]
    fn a_long_erase_selects_all_and_erases_once() {
        let erase = "\u{8}".repeat(phonedriver_core::device::LONG_ERASE + 1);
        assert_eq!(
            keys_for(&TextInput::Keystrokes(erase)).unwrap(),
            [[0x04, COMMAND], [0x2A, 0]]
        );
        assert_eq!(
            keys_for(&TextInput::Keystrokes("\u{8}\u{8}".into())).unwrap(),
            [[0x2A, 0], [0x2A, 0]]
        );
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_secret_typed_as_keys_reaches_the_helper_as_usages_alone() {
        let (mut io, home) = helper_answering(":").await;
        let keys = keys_for(&TextInput::PasteSecret("hunter2".into())).unwrap();
        io.keys(&keys, false).await.unwrap();
        assert_eq!(ops(home.path()), ["keys"]);
        let sent = json!({"op": "keys", "keys": keys}).to_string();
        assert!(!sent.contains("hunter"), "{sent}");
    }

    #[test]
    fn a_path_is_sent_with_every_point_and_its_time() {
        let at = |x, y, t_ms| TimedPoint {
            at: Point { x, y },
            t_ms,
        };
        assert_eq!(
            request(&[at(10.0, 20.5, 0), at(10.0, 20.5, 40)], false),
            json!({"op": "touch", "path": [{"x": 10.0, "y": 20.5, "t_ms": 0}, {"x": 10.0, "y": 20.5, "t_ms": 40}]})
        );
    }

    #[test]
    fn a_scrolls_held_points_go_half_a_point_back_and_forth_and_a_swipes_as_they_were() {
        use phonedriver_core::error::Direction;
        use phonedriver_core::geometry::Rect;
        let area = Rect {
            x: 0.0,
            y: 0.0,
            w: 402.0,
            h: 792.0,
        };
        let g = phonedriver_core::gesture::scroll(area, Direction::Down);
        let path = &g.fingers[0];
        let end = path[10].at;
        let sent = |rest| request(path, rest)["path"].as_array().unwrap().clone();
        let scrolled = sent(true);
        assert_eq!(scrolled.len(), path.len());
        for (i, (p, s)) in path.iter().zip(&scrolled).enumerate() {
            assert_eq!(
                (
                    s["x"].as_f64().unwrap() as f32,
                    s["t_ms"].as_u64().unwrap() as u32
                ),
                (p.at.x, p.t_ms)
            );
            let y = s["y"].as_f64().unwrap() as f32;
            if i <= 10 {
                assert_eq!(y, p.at.y, "point {i} moves as it did");
            } else {
                let off = if (i - 10) % 2 == 1 { 0.5 } else { -0.5 };
                assert_eq!(y, end.y + off, "held point {i}");
            }
        }
        let swiped: Vec<Value> = path
            .iter()
            .map(|p| json!({"x": p.at.x, "y": p.at.y, "t_ms": p.t_ms}))
            .collect();
        assert_eq!(sent(false), swiped);
    }

    #[test]
    fn a_tap_holds_the_finger_down_long_enough_for_a_switch_to_take_it() {
        let at = |t_ms| TimedPoint {
            at: Point { x: 356.0, y: 249.0 },
            t_ms,
        };
        assert_eq!(
            request(&[at(0), at(0)], false)["path"][1]["t_ms"],
            json!(crate::touch::TAP_HOLD_MS)
        );
    }
}
