//! One line of the link between the agent's machine and a host: a frame wrapping a line of the daemon's own protocol.
//!
//! The link carries many connections to the host's daemon at once, so a frame names a channel. The wrapped line is
//! the protocol's line unchanged. Frames are 7-bit ASCII: a shell between ssh and the program on a Windows host may
//! re-encode what it passes, and an escaped character survives that.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq)]
pub enum Frame {
    Hello {
        version: String,
    },
    Open(u32),
    Close(u32, Option<String>),
    Line(u32, String),
    /// Ask the host for a folder to put files in, under its `tmp`.
    Stage(u32),
    /// Ask the host for a file under its `tmp`, or name where one is to be written.
    Get(u32, String),
    Put(u32, String),
    Data(u32, Vec<u8>, bool),
    Stored(u32, String),
    Del(u32, String),
}

impl Frame {
    pub fn encode(&self) -> String {
        let value = match self {
            Frame::Hello { version } => json!({"farm": 1, "version": version}),
            Frame::Open(ch) => json!({"ch": ch, "open": true}),
            Frame::Close(ch, None) => json!({"ch": ch, "close": true}),
            Frame::Close(ch, Some(why)) => json!({"ch": ch, "close": true, "why": why}),
            Frame::Line(ch, line) => json!({"ch": ch, "line": line}),
            Frame::Stage(ch) => json!({"ch": ch, "stage": true}),
            Frame::Get(ch, path) => json!({"ch": ch, "get": path}),
            Frame::Put(ch, path) => json!({"ch": ch, "put": path}),
            Frame::Data(ch, bytes, eof) => {
                json!({"ch": ch, "data": STANDARD.encode(bytes), "eof": eof})
            }
            Frame::Stored(ch, path) => json!({"ch": ch, "stored": path}),
            Frame::Del(ch, path) => json!({"ch": ch, "del": path}),
        };
        ascii(&value.to_string())
    }

    pub fn decode(text: &str) -> Result<Frame, String> {
        let v: Value = serde_json::from_str(text).map_err(|e| format!("not JSON: {e}"))?;
        if v["farm"] == 1 {
            let version = v["version"].as_str().unwrap_or_default().to_string();
            return Ok(Frame::Hello { version });
        }
        let ch = v["ch"]
            .as_u64()
            .and_then(|c| u32::try_from(c).ok())
            .ok_or("a frame without a channel")?;
        if v["open"] == true {
            return Ok(Frame::Open(ch));
        }
        if v["close"] == true {
            return Ok(Frame::Close(ch, v["why"].as_str().map(str::to_string)));
        }
        let text = |key: &str| v[key].as_str().map(str::to_string);
        if v["stage"] == true {
            return Ok(Frame::Stage(ch));
        }
        if let Some(data) = v["data"].as_str() {
            let bytes = STANDARD
                .decode(data)
                .map_err(|e| format!("bad data: {e}"))?;
            return Ok(Frame::Data(ch, bytes, v["eof"] == true));
        }
        if let Some(line) = text("line") {
            Ok(Frame::Line(ch, line))
        } else if let Some(path) = text("get") {
            Ok(Frame::Get(ch, path))
        } else if let Some(path) = text("put") {
            Ok(Frame::Put(ch, path))
        } else if let Some(path) = text("stored") {
            Ok(Frame::Stored(ch, path))
        } else if let Some(path) = text("del") {
            Ok(Frame::Del(ch, path))
        } else {
            Err("a frame that says nothing a link knows".into())
        }
    }
}

fn ascii(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    for c in json.chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            let mut units = [0u16; 2];
            for unit in c.encode_utf16(&mut units) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_frame_round_trips() {
        for frame in [
            Frame::Hello {
                version: "0.2.0".into(),
            },
            Frame::Open(7),
            Frame::Close(7, None),
            Frame::Close(7, Some("the daemon is gone".into())),
            Frame::Line(3, r#"{"jsonrpc":"2.0","id":1,"method":"devices"}"#.into()),
            Frame::Stage(4),
            Frame::Get(4, "C:/h/tmp/farm-1/a.png".into()),
            Frame::Put(4, "C:/h/tmp/farm-1/b.apk".into()),
            Frame::Data(4, vec![0, 255, 7, 8], false),
            Frame::Data(4, vec![], true),
            Frame::Stored(4, "C:/h/tmp/farm-1".into()),
            Frame::Del(4, "C:/h/tmp/farm-1/b.apk".into()),
        ] {
            assert_eq!(Frame::decode(&frame.encode()).unwrap(), frame);
        }
    }

    #[test]
    fn a_frame_is_one_ascii_line_whatever_the_wrapped_text_holds() {
        let line = "{\"text\":\"Pay €49.99 \u{1f600}\\n\"}\n".to_string();
        let frame = Frame::Line(1, line.clone());
        let wire = frame.encode();
        assert!(wire.is_ascii(), "{wire}");
        assert!(!wire.contains('\n'), "{wire}");
        assert_eq!(Frame::decode(&wire).unwrap(), Frame::Line(1, line));
    }

    #[test]
    fn nonsense_is_refused_with_a_reason() {
        assert!(Frame::decode("not json").unwrap_err().contains("not JSON"));
        assert!(
            Frame::decode(r#"{"line":"x"}"#)
                .unwrap_err()
                .contains("channel")
        );
        assert!(Frame::decode(r#"{"ch":1}"#).is_err());
    }
}
