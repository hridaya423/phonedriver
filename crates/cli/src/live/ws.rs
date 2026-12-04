//! The part of WebSocket (RFC 6455) a page needs: the handshake's accept key, frames from a browser (always masked)
//! and frames to one (never masked). Messages are capped so a page cannot make the process hold more than `MAX`.

use std::io;

use base64::Engine;
use sha1::{Digest, Sha1};
use tokio::io::{AsyncRead, AsyncReadExt};

pub const MAX: usize = 1 << 20;
const CONTROL_MAX: usize = 125;
const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

pub fn accept_key(key: &str) -> String {
    let mut sha = Sha1::new();
    sha.update(key.as_bytes());
    sha.update(GUID.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(sha.finalize())
}

#[derive(Debug, PartialEq, Eq)]
pub enum Frame {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong,
    Close,
}

fn bad(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why.to_string())
}

/// The pieces of a message that has not ended: whether it is text, and what has come.
pub type Pieces = Option<(bool, Vec<u8>)>;

/// The next message from the page. A message in pieces is joined; a control frame may come between the pieces,
/// and `joined` keeps them across it.
pub async fn read<R: AsyncRead + Unpin>(r: &mut R, joined: &mut Pieces) -> io::Result<Frame> {
    loop {
        let mut head = [0u8; 2];
        r.read_exact(&mut head).await?;
        let fin = head[0] & 0x80 != 0;
        if head[0] & 0x70 != 0 {
            return Err(bad("a reserved bit is set"));
        }
        let opcode = head[0] & 0x0f;
        if head[1] & 0x80 == 0 {
            return Err(bad("the page's frame is not masked"));
        }
        let len = match head[1] & 0x7f {
            126 => {
                let mut b = [0u8; 2];
                r.read_exact(&mut b).await?;
                usize::from(u16::from_be_bytes(b))
            }
            127 => {
                let mut b = [0u8; 8];
                r.read_exact(&mut b).await?;
                usize::try_from(u64::from_be_bytes(b)).unwrap_or(usize::MAX)
            }
            n => usize::from(n),
        };
        let held = (*joined).as_ref().map_or(0, |(_, b)| b.len());
        if len > MAX || held + len > MAX {
            return Err(bad("a message is larger than 1 MiB"));
        }
        let mut mask = [0u8; 4];
        r.read_exact(&mut mask).await?;
        let mut data = vec![0u8; len];
        r.read_exact(&mut data).await?;
        for (i, b) in data.iter_mut().enumerate() {
            *b ^= mask[i % 4];
        }
        if opcode >= 0x8 && (!fin || len > CONTROL_MAX) {
            return Err(bad("a control frame in pieces or over 125 bytes"));
        }
        match opcode {
            0x8 => return Ok(Frame::Close),
            0x9 => return Ok(Frame::Ping(data)),
            0xA => return Ok(Frame::Pong),
            0x0..=0x2 => {
                let text = match (opcode, &mut *joined) {
                    (0x0, Some((text, buf))) => {
                        buf.extend_from_slice(&data);
                        *text
                    }
                    (0x1 | 0x2, None) => {
                        let text = opcode == 0x1;
                        if fin {
                            return finish(text, data);
                        }
                        *joined = Some((text, data));
                        continue;
                    }
                    _ => return Err(bad("a frame out of order")),
                };
                if fin {
                    let (_, buf) = joined.take().unwrap_or_default();
                    return finish(text, buf);
                }
            }
            _ => return Err(bad("an opcode WebSocket does not define")),
        }
    }
}

fn finish(text: bool, data: Vec<u8>) -> io::Result<Frame> {
    if text {
        String::from_utf8(data)
            .map(Frame::Text)
            .map_err(|_| bad("text that is not UTF-8"))
    } else {
        Ok(Frame::Binary(data))
    }
}

fn head(opcode: u8, len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(10 + len);
    out.push(0x80 | opcode);
    match len {
        n if n < 126 => out.push(n as u8),
        n if n <= usize::from(u16::MAX) => {
            out.push(126);
            out.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            out.push(127);
            out.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    out
}

fn frame(opcode: u8, data: &[u8]) -> Vec<u8> {
    let mut out = head(opcode, data.len());
    out.extend_from_slice(data);
    out
}

pub fn text(s: &str) -> Vec<u8> {
    frame(0x1, s.as_bytes())
}

/// The start of a binary message of `len` bytes, with room for them, so that a video unit is read straight into it.
pub fn binary_head(len: usize) -> Vec<u8> {
    head(0x2, len)
}

pub fn pong(data: &[u8]) -> Vec<u8> {
    frame(0xA, data)
}

/// The first byte of a close frame.
pub const CLOSE_HEAD: u8 = 0x88;

pub fn close() -> Vec<u8> {
    frame(0x8, &[])
}

pub fn protocol_error() -> Vec<u8> {
    frame(0x8, &1002u16.to_be_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn masked(opcode: u8, fin: bool, data: &[u8]) -> Vec<u8> {
        let mask = [0x37, 0xfa, 0x21, 0x3d];
        let mut out = vec![if fin { 0x80 } else { 0 } | opcode];
        match data.len() {
            n if n < 126 => out.push(0x80 | n as u8),
            n => {
                out.push(0x80 | 126);
                out.extend_from_slice(&(n as u16).to_be_bytes());
            }
        }
        out.extend_from_slice(&mask);
        out.extend(data.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        out
    }

    #[test]
    fn the_accept_key_is_the_one_in_the_rfc() {
        assert_eq!(
            accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[tokio::test]
    async fn a_masked_text_frame_is_read_and_a_split_message_is_joined_around_a_ping() {
        let mut bytes = masked(0x1, true, b"hello");
        bytes.extend(masked(0x1, false, b"he"));
        bytes.extend(masked(0x9, true, b"p"));
        bytes.extend(masked(0x0, true, b"llo"));
        let mut r = &bytes[..];
        let mut joined = None;
        assert_eq!(
            read(&mut r, &mut joined).await.unwrap(),
            Frame::Text("hello".into())
        );
        assert_eq!(
            read(&mut r, &mut joined).await.unwrap(),
            Frame::Ping(b"p".to_vec())
        );
        assert_eq!(
            read(&mut r, &mut joined).await.unwrap(),
            Frame::Text("hello".into())
        );
    }

    #[tokio::test]
    async fn a_frame_that_is_not_masked_or_is_too_big_is_refused() {
        let mut r = &[0x81u8, 0x01, b'x'][..];
        assert!(read(&mut r, &mut None).await.is_err());
        let mut big = vec![0x82u8, 0x80 | 127];
        big.extend_from_slice(&(MAX as u64 + 1).to_be_bytes());
        let mut r = &big[..];
        assert!(read(&mut r, &mut None).await.is_err());
    }

    #[test]
    fn frames_to_the_page_carry_their_length() {
        assert_eq!(text("hi"), [0x81, 2, b'h', b'i']);
        let long = "x".repeat(300);
        let f = text(&long);
        assert_eq!(&f[..4], [0x81, 126, 1, 44]);
        assert_eq!(f.len(), 304);
    }

    #[tokio::test]
    async fn a_control_frame_that_is_split_or_over_125_bytes_is_a_protocol_error() {
        for opcode in [0x8, 0x9, 0xA] {
            for bytes in [masked(opcode, false, b"x"), masked(opcode, true, &[1; 126])] {
                let mut r = &bytes[..];
                let refused = read(&mut r, &mut None).await.unwrap_err();
                assert_eq!(refused.kind(), io::ErrorKind::InvalidData, "{opcode}");
                assert!(
                    r.is_empty(),
                    "the whole frame is read, so the close reaches the page"
                );
            }
        }
        let longest = masked(0x9, true, &[1; 125]);
        assert_eq!(
            read(&mut &longest[..], &mut None).await.unwrap(),
            Frame::Ping(vec![1; 125])
        );
    }
}
