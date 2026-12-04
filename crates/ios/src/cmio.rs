//! `cmio`: a physical iPhone's screen as QuickTime sees it, through CoreMediaIO's screen capture devices on a Mac,
//! with nothing installed on the device (decision D1157). The helper is compiled from `ios-runner/CMIO/cmio.m` with
//! Xcode's clang on first use; off a Mac every call answers `Unsupported`.

use std::path::Path;

use phonedriver_core::error::{Error, Op};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt};

pub type Result<T> = std::result::Result<T, Error>;

/// `1` (or `true`, `on`, `yes`) takes a physical iPhone's screenshots through its QuickTime capture on a Mac, for iOS 17 to 26 on a cable
/// (decision D1158). Off by default: the capture has not been run against a phone the runner drives at the same time.
pub const ENV: &str = "PHONEDRIVER_IOS_CMIO";

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const SOURCE: &str = include_str!("../../../ios-runner/CMIO/cmio.m");

/// The largest record the helper may send: a BGRA picture of a 13-inch iPad's screen is 22 MB.
const MAX_RECORD: u32 = 64 << 20;

/// How long `list` waits for devices to show up; P5 measured the first picture 3.2 s after the property was set.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const LIST_WAIT_MS: u32 = 2_500;
#[cfg(target_os = "macos")]
const LIST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
#[cfg(target_os = "macos")]
const START_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);
#[cfg(target_os = "macos")]
const SHOT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CaptureDevice {
    pub id: String,
    pub name: String,
    pub model: String,
}

#[derive(Debug, PartialEq)]
pub enum Record {
    Json(Value),
    Png(Vec<u8>),
    Jpeg(Vec<u8>),
    Bgra {
        width: u32,
        height: u32,
        stride: u32,
        pixels: Vec<u8>,
    },
}

fn failed(detail: String) -> Error {
    Error::Transport { detail }
}

#[cfg_attr(target_os = "macos", allow(dead_code))]
fn unsupported() -> Error {
    Error::Unsupported {
        op: Op::Screenshot,
        reason: "QuickTime screen capture of an iPhone needs a Mac",
    }
}

/// One record from its kind byte and payload.
pub fn decode(kind: u8, payload: Vec<u8>) -> Result<Record> {
    match kind {
        b'J' => serde_json::from_slice(&payload)
            .map(Record::Json)
            .map_err(|e| failed(format!("cmio sent JSON that does not parse: {e}"))),
        b'P' => Ok(Record::Png(payload)),
        b'K' => Ok(Record::Jpeg(payload)),
        b'B' => {
            let word = |i: usize| {
                payload
                    .get(i * 4..i * 4 + 4)
                    .map(|b| u32::from_be_bytes(b.try_into().expect("four bytes")))
            };
            let (Some(width), Some(height), Some(stride)) = (word(0), word(1), word(2)) else {
                return Err(failed("cmio sent a BGRA picture without its size".into()));
            };
            let pixels = payload[12..].to_vec();
            if stride < width.saturating_mul(4)
                || pixels.len() as u64 != stride as u64 * height as u64
            {
                return Err(failed(format!(
                    "cmio sent a {width}x{height} BGRA picture of {} bytes at {stride} a row",
                    pixels.len()
                )));
            }
            Ok(Record::Bgra {
                width,
                height,
                stride,
                pixels,
            })
        }
        other => Err(failed(format!(
            "cmio sent a record of unknown kind {other:#04x}"
        ))),
    }
}

/// The next record, or `None` when the stream ends between two records.
pub async fn read_record<R: AsyncRead + Unpin>(r: &mut R) -> Result<Option<Record>> {
    let mut head = [0u8; 5];
    match r.read_exact(&mut head[..1]).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(failed(format!("cmio: {e}"))),
    }
    let cut = |e: std::io::Error| failed(format!("cmio stopped inside a record: {e}"));
    r.read_exact(&mut head[1..]).await.map_err(cut)?;
    let length = u32::from_be_bytes(head[1..].try_into().expect("four bytes"));
    if length > MAX_RECORD {
        return Err(failed(format!("cmio announced a record of {length} bytes")));
    }
    let mut payload = vec![0; length as usize];
    r.read_exact(&mut payload).await.map_err(cut)?;
    decode(head[0], payload).map(Some)
}

/// A UDID or capture id as letters and digits in lower case: `00008110-001A2B3C4D5E801E` and
/// `00008110001a2b3c4d5e801e` are the same device.
pub fn normalize_udid(id: &str) -> String {
    id.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// The capture device of the phone `udid`: the one whose id is its UDID, else the only one with its name. P5 saw
/// `uniqueID` hold a CoreMediaIO UUID rather than the UDID, so the name is what usually matches; two phones with one
/// name match neither, and no other device is ever taken for it.
pub fn pick<'a>(
    devices: &'a [CaptureDevice],
    udid: &str,
    name: Option<&str>,
) -> Option<&'a CaptureDevice> {
    let udid = normalize_udid(udid);
    if let Some(d) = devices
        .iter()
        .find(|d| !udid.is_empty() && normalize_udid(&d.id) == udid)
    {
        return Some(d);
    }
    let name = name?.trim();
    let mut named = devices
        .iter()
        .filter(|d| !name.is_empty() && d.name.trim().eq_ignore_ascii_case(name));
    match (named.next(), named.next()) {
        (Some(d), None) => Some(d),
        _ => None,
    }
}

/// Whether a phone that runs `os` (as `iOS 26.5`) takes its screenshots through the capture: asked for with [`ENV`],
/// on a Mac, iOS 17 to 26. iOS 27 has the CoreDevice display stream.
pub fn wanted(os: &str, asked: Option<&str>) -> bool {
    let major = os
        .trim_start_matches("iOS ")
        .split('.')
        .next()
        .and_then(|m| m.parse::<u32>().ok());
    let asked = asked.is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "on" | "yes"
        )
    });
    cfg!(target_os = "macos") && asked && major.is_some_and(|m| (17..=26).contains(&m))
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn hash() -> String {
    Sha256::digest(SOURCE.as_bytes())[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The answer of the helper's first record: its payload when it says ok, else its error, a permission refusal as
/// `Refused`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn answered(record: Option<Record>) -> Result<Value> {
    let Some(Record::Json(v)) = record else {
        return Err(failed("cmio did not answer".into()));
    };
    if v["ok"] == true {
        return Ok(v);
    }
    let error = v["error"].as_str().unwrap_or("failed").to_string();
    Err(match v["code"].as_str() {
        Some("permission") => Error::Refused { detail: error },
        _ => failed(format!("cmio: {error}")),
    })
}

/// A device's screen, one picture each time it is asked.
pub struct Capture {
    #[cfg(target_os = "macos")]
    _child: tokio::process::Child,
    #[cfg(target_os = "macos")]
    stdin: tokio::process::ChildStdin,
    #[cfg(target_os = "macos")]
    stdout: tokio::process::ChildStdout,
    pub width: u32,
    pub height: u32,
}

#[cfg(target_os = "macos")]
mod mac {
    use std::path::{Path, PathBuf};
    use std::process::Stdio;

    use tokio::io::AsyncWriteExt;
    use tokio::process::Command;

    use super::*;

    /// Compiles the helper once per source hash under `<home>/cmio/<hash>`, removing the builds of other sources.
    pub(super) async fn build(home: &Path) -> Result<PathBuf> {
        static BUILDING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _one_at_a_time = BUILDING.lock().await;
        let hash = hash();
        let root = home.join("cmio");
        let dir = root.join(&hash);
        let exe = dir.join("cmio");
        if exe.is_file() {
            return Ok(exe);
        }
        std::fs::create_dir_all(&dir)
            .and_then(|()| std::fs::write(dir.join("cmio.m"), SOURCE))
            .map_err(|e| failed(format!("cannot write {}: {e}", dir.display())))?;
        let out = Command::new("xcrun")
            .args(["clang", "-O2", "-fobjc-arc", "-framework", "Foundation"])
            .args(["-framework", "AVFoundation", "-framework", "CoreMedia"])
            .args(["-framework", "CoreMediaIO", "-framework", "CoreVideo"])
            .args(["-framework", "CoreGraphics", "-framework", "ImageIO"])
            .args(["cmio.m", "-o", "cmio.part"])
            .current_dir(&dir)
            .stdin(Stdio::null())
            .output()
            .await
            .map_err(|e| failed(format!("cannot run xcrun clang: {e}")))?;
        if !out.status.success() {
            return Err(failed(format!(
                "xcrun clang could not build cmio: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        std::fs::rename(dir.join("cmio.part"), &exe)
            .map_err(|e| failed(format!("cannot keep {}: {e}", exe.display())))?;
        for entry in std::fs::read_dir(&root).into_iter().flatten().flatten() {
            if entry.file_name() != hash.as_str() {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
        Ok(exe)
    }

    pub(super) fn command(exe: &Path) -> Command {
        let mut c = Command::new(exe);
        c.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        c
    }

    pub(super) async fn ask(stdin: &mut tokio::process::ChildStdin) -> Result<()> {
        stdin
            .write_all(b"shot\n")
            .await
            .map_err(|e| failed(format!("cmio: {e}")))
    }
}

/// The screen capture devices this Mac offers.
pub async fn list(home: &Path) -> Result<Vec<CaptureDevice>> {
    #[cfg(target_os = "macos")]
    {
        let exe = mac::build(home).await?;
        let mut child = mac::command(&exe)
            .args(["list", &LIST_WAIT_MS.to_string()])
            .spawn()
            .map_err(|e| failed(format!("cannot start cmio: {e}")))?;
        let mut stdout = child.stdout.take().expect("piped stdout");
        let rec = tokio::time::timeout(LIST_TIMEOUT, read_record(&mut stdout))
            .await
            .map_err(|_| failed("cmio list timed out".into()))??;
        let v = answered(rec)?;
        serde_json::from_value(v["devices"].clone())
            .map_err(|e| failed(format!("cmio listed devices oddly: {e}")))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = home;
        Err(unsupported())
    }
}

impl Capture {
    /// Starts capturing the device `id`, its pictures at `scale` of its pixels; returns once the first came.
    pub async fn start(home: &Path, id: &str, scale: f32) -> Result<Capture> {
        #[cfg(target_os = "macos")]
        {
            let exe = mac::build(home).await?;
            let mut child = mac::command(&exe)
                .args(["capture", id, "png", &scale.to_string()])
                .spawn()
                .map_err(|e| failed(format!("cannot start cmio: {e}")))?;
            let stdin = child.stdin.take().expect("piped stdin");
            let mut stdout = child.stdout.take().expect("piped stdout");
            let rec = tokio::time::timeout(START_TIMEOUT, read_record(&mut stdout))
                .await
                .map_err(|_| failed("cmio capture timed out waiting for first picture".into()))??;
            let ready = answered(rec)?;
            Ok(Capture {
                _child: child,
                stdin,
                stdout,
                width: ready["w"].as_u64().unwrap_or_default() as u32,
                height: ready["h"].as_u64().unwrap_or_default() as u32,
            })
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (home, id, scale);
            Err(unsupported())
        }
    }

    /// The newest picture as a PNG.
    pub async fn png(&mut self) -> Result<Vec<u8>> {
        #[cfg(target_os = "macos")]
        {
            mac::ask(&mut self.stdin).await?;
            let rec = tokio::time::timeout(SHOT_TIMEOUT, read_record(&mut self.stdout))
                .await
                .map_err(|_| failed("cmio timed out taking a picture".into()))??;
            match rec {
                Some(Record::Png(png)) => Ok(png),
                Some(Record::Json(v)) => Err(answered(Some(Record::Json(v)))
                    .err()
                    .unwrap_or_else(|| failed("cmio answered without a picture".into()))),
                Some(_) => Err(failed("cmio sent a picture in another format".into())),
                None => Err(failed("cmio stopped".into())),
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(unsupported())
        }
    }
}

/// Puts `script` where the built helper of `home` is looked for.
#[cfg(all(test, target_os = "macos"))]
fn stand_in(home: &Path, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    let dir = home.join("cmio").join(hash());
    std::fs::create_dir_all(&dir).unwrap();
    let exe = dir.join("cmio");
    std::fs::write(&exe, script).unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(kind: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![kind];
        out.extend((payload.len() as u32).to_be_bytes());
        out.extend(payload);
        out
    }

    #[tokio::test]
    async fn records_of_every_kind_are_read_in_turn_and_the_stream_ends_between_them() {
        let mut bgra = Vec::new();
        for w in [2u32, 1, 8] {
            bgra.extend(w.to_be_bytes());
        }
        bgra.extend([7u8; 8]);
        let mut stream = record(b'J', br#"{"ok":true,"w":2}"#);
        stream.extend(record(b'P', b"\x89PNG"));
        stream.extend(record(b'K', b"\xff\xd8"));
        stream.extend(record(b'B', &bgra));
        let mut r = stream.as_slice();
        assert_eq!(
            read_record(&mut r).await.unwrap(),
            Some(Record::Json(serde_json::json!({"ok": true, "w": 2})))
        );
        assert_eq!(
            read_record(&mut r).await.unwrap(),
            Some(Record::Png(b"\x89PNG".to_vec()))
        );
        assert_eq!(
            read_record(&mut r).await.unwrap(),
            Some(Record::Jpeg(b"\xff\xd8".to_vec()))
        );
        assert_eq!(
            read_record(&mut r).await.unwrap(),
            Some(Record::Bgra {
                width: 2,
                height: 1,
                stride: 8,
                pixels: vec![7; 8]
            })
        );
        assert_eq!(read_record(&mut r).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_cut_record_an_unknown_kind_a_huge_length_and_a_short_picture_fail() {
        let whole = record(b'P', b"abcdef");
        assert!(read_record(&mut &whole[..8]).await.is_err());
        assert!(read_record(&mut &whole[..3]).await.is_err());
        assert!(
            read_record(&mut record(b'Z', b"x").as_slice())
                .await
                .is_err()
        );
        let mut huge = vec![b'P'];
        huge.extend((MAX_RECORD + 1).to_be_bytes());
        assert!(read_record(&mut huge.as_slice()).await.is_err());
        let mut short = Vec::new();
        for w in [2u32, 2, 8] {
            short.extend(w.to_be_bytes());
        }
        short.extend([0u8; 8]);
        assert!(decode(b'B', short).is_err());
        assert!(decode(b'B', vec![0; 5]).is_err());
        assert!(decode(b'J', b"{".to_vec()).is_err());
    }

    #[test]
    fn a_udid_matches_with_or_without_dashes_in_any_case() {
        assert_eq!(
            normalize_udid("00008110-001A2B3C4D5E801E"),
            normalize_udid("00008110001a2b3c4d5e801e")
        );
        assert_eq!(normalize_udid(" ab-CD "), "abcd");
    }

    #[test]
    fn a_device_is_picked_by_its_udid_else_by_its_one_name_and_never_by_guess() {
        let d = |id: &str, name: &str| CaptureDevice {
            id: id.into(),
            name: name.into(),
            model: "iOS Device".into(),
        };
        let devices = [
            d("00008110001A2B3C4D5E801E", "Work phone"),
            d("6F2C1A2E-0000-4000-8000-000000000001", "Test iPad"),
            d("6F2C1A2E-0000-4000-8000-000000000002", "Twin"),
            d("6F2C1A2E-0000-4000-8000-000000000003", "Twin"),
        ];
        assert_eq!(
            pick(&devices, "00008110-001a2b3c4d5e801e", None).map(|d| &d.name[..]),
            Some("Work phone")
        );
        assert_eq!(
            pick(&devices, "00008120-000000000000001E", Some(" test ipad")).map(|d| &d.name[..]),
            Some("Test iPad")
        );
        assert_eq!(
            pick(&devices, "00008120-000000000000001E", Some("Twin")),
            None
        );
        assert_eq!(pick(&devices, "00008120-000000000000001E", None), None);
        assert_eq!(
            pick(&devices[..1], "00008120-000000000000001E", Some("")),
            None
        );
    }

    #[test]
    fn only_an_asked_for_phone_on_ios_17_to_26_on_a_mac_is_captured() {
        let mac = cfg!(target_os = "macos");
        assert_eq!(wanted("iOS 26.5", Some("1")), mac);
        assert_eq!(wanted("iOS 17.0", Some("1")), mac);
        assert!(!wanted("iOS 16.7", Some("1")));
        assert!(!wanted("iOS 27.0.1", Some("1")));
        assert!(!wanted("iOS 26.5", None));
        assert!(!wanted("iOS 26.5", Some("0")));
        for on in ["true", "TRUE", "on", "yes", " 1 "] {
            assert_eq!(wanted("iOS 26.5", Some(on)), mac, "{on}");
        }
        for off in ["false", "off", "no", "", "2"] {
            assert!(!wanted("iOS 26.5", Some(off)), "{off}");
        }
    }

    #[test]
    fn a_refusal_for_permission_is_refused_and_other_failures_are_transport() {
        let json = |v| Some(Record::Json(v));
        assert!(matches!(
            answered(json(serde_json::json!({"ok": false, "code": "permission", "error": "allow it"}))),
            Err(Error::Refused { detail }) if detail == "allow it"
        ));
        assert!(matches!(
            answered(json(serde_json::json!({"ok": false, "code": "no_device", "error": "none"}))),
            Err(Error::Transport { detail }) if detail == "cmio: none"
        ));
        assert!(answered(None).is_err());
        assert!(answered(Some(Record::Png(vec![]))).is_err());
    }

    #[cfg(not(target_os = "macos"))]
    #[tokio::test]
    async fn off_a_mac_the_capture_is_unsupported() {
        let home = std::env::temp_dir();
        assert!(matches!(list(&home).await, Err(Error::Unsupported { .. })));
        assert!(matches!(
            Capture::start(&home, "id", 1.0).await,
            Err(Error::Unsupported { .. })
        ));
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_built_helper_is_reused_and_its_pictures_are_read_one_per_request() {
        let home = tempfile::tempdir().unwrap();
        stand_in(
            home.path(),
            r#"#!/bin/bash
rec() { printf "$1\x00\x00\x00\x$(printf %02x ${#2})"; printf '%s' "$2"; }
if [ "$1" = list ]; then
  rec J '{"ok":true,"devices":[{"id":"6F2C","name":"Test iPad","model":"iOS Device"}]}'
  exit 0
fi
[ "$1 $2 $3 $4" = "capture 6F2C png 0.5" ] || exit 3
rec J '{"ok":true,"w":10,"h":20}'
n=0
while IFS= read -r line; do
  n=$((n+1))
  rec P "P$n"
done
"#,
        );
        let devices = list(home.path()).await.unwrap();
        assert_eq!(devices[0].name, "Test iPad");
        let mut capture = Capture::start(home.path(), &devices[0].id, 0.5)
            .await
            .unwrap();
        assert_eq!((capture.width, capture.height), (10, 20));
        assert_eq!(capture.png().await.unwrap(), b"P1");
        assert_eq!(capture.png().await.unwrap(), b"P2");
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_helper_that_says_macos_refused_permission_is_refused() {
        let home = tempfile::tempdir().unwrap();
        stand_in(
            home.path(),
            r#"#!/bin/bash
rec() { printf "$1\x00\x00\x00\x$(printf %02x ${#2})"; printf '%s' "$2"; }
rec J '{"ok":false,"code":"permission","error":"allow it"}'
exit 1
"#,
        );
        assert!(matches!(
            Capture::start(home.path(), "6F2C", 1.0).await,
            Err(Error::Refused { .. })
        ));
    }

    /// Compiles the real helper with Xcode's clang and lists this Mac's capture devices.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    #[ignore = "compiles ios-runner/CMIO/cmio.m with Xcode's clang"]
    async fn the_helper_compiles_and_lists_without_a_device() {
        let home = tempfile::tempdir().unwrap();
        let stale = home.path().join("cmio").join("0000000000000000");
        std::fs::create_dir_all(&stale).unwrap();
        let devices = list(home.path()).await.unwrap();
        println!("capture devices: {}", devices.len());
        assert!(!stale.exists(), "the build of another source is removed");
        assert!(home.path().join("cmio").join(hash()).join("cmio").is_file());
    }
}
