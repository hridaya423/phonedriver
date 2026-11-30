//! DTX framing as the accessibility service uses it (decision D143): calls with archived arguments, replies and
//! acknowledgements, each message whole or in fragments.
//!
//! idevice has a DTX client. It keeps what an answer to the device needs, a message's identifier and conversation
//! index, to itself, and its reader indexes into what the device sent before it checks a length, so this is a codec
//! of its own.

use tokio::io::{AsyncRead, AsyncReadExt};

use crate::axp::{self, Plain};

const MAGIC: u32 = 0x1F3D_5B79;
const HEADER: usize = 32;
const PAYLOAD_HEADER: usize = 16;
const AUX_MAGIC: u64 = 0x1F0;
const AUX_HEADER: usize = 16;
/// DIYgod/pinky saw the device push trees of up to 1.7 MB (a home screen with its icons); a length far over that is
/// not a message.
const LARGEST: usize = 64 << 20;

pub const ACK: u8 = 0;
pub const CALL: u8 = 2;
pub const REPLY: u8 = 3;

#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub identifier: u32,
    pub conversation: u32,
    /// As written on the wire.
    pub channel: i32,
    pub expects_reply: bool,
    pub kind: u8,
    /// The archives of a call's arguments.
    pub arguments: Vec<Vec<u8>>,
    /// The archive of a call's selector, or of the value a reply returns.
    pub payload: Vec<u8>,
}

impl Message {
    pub fn selector(&self) -> Option<String> {
        match (self.kind, axp::read(&self.payload)) {
            (CALL, Some(axp::Ax::Text(selector))) => Some(selector),
            _ => None,
        }
    }
}

fn frame(message: &Message) -> Vec<u8> {
    let mut aux = Vec::new();
    if !message.arguments.is_empty() {
        let mut entries = Vec::new();
        for argument in &message.arguments {
            entries.extend(0x0a_u32.to_le_bytes());
            entries.extend(0x02_u32.to_le_bytes());
            entries.extend((argument.len() as u32).to_le_bytes());
            entries.extend(argument);
        }
        aux.extend(AUX_MAGIC.to_le_bytes());
        aux.extend((entries.len() as u64).to_le_bytes());
        aux.extend(entries);
    }
    let body = aux.len() + message.payload.len();
    let mut out = Vec::with_capacity(HEADER + PAYLOAD_HEADER + body);
    out.extend(MAGIC.to_le_bytes());
    out.extend((HEADER as u32).to_le_bytes());
    out.extend(0_u16.to_le_bytes());
    out.extend(1_u16.to_le_bytes());
    out.extend(((PAYLOAD_HEADER + body) as u32).to_le_bytes());
    out.extend(message.identifier.to_le_bytes());
    out.extend(message.conversation.to_le_bytes());
    out.extend(message.channel.to_le_bytes());
    out.extend(u32::from(message.expects_reply).to_le_bytes());
    out.extend([message.kind, 0, 0, 0]);
    out.extend((aux.len() as u32).to_le_bytes());
    out.extend((body as u64).to_le_bytes());
    out.extend(aux);
    out.extend(&message.payload);
    out
}

/// A call of `selector` on the global channel.
pub fn call(
    identifier: u32,
    selector: &str,
    arguments: Vec<Vec<u8>>,
    expects_reply: bool,
) -> Vec<u8> {
    frame(&Message {
        identifier,
        conversation: 0,
        channel: 0,
        expects_reply,
        kind: CALL,
        arguments,
        payload: axp::archive(&Plain::Text(selector)),
    })
}

/// The answer to a message of the device: an acknowledgement, or with `value` the archive it returns.
pub fn reply(to: &Message, value: Option<Vec<u8>>) -> Vec<u8> {
    frame(&Message {
        identifier: to.identifier,
        conversation: to.conversation + 1,
        channel: to.channel,
        expects_reply: false,
        kind: if value.is_some() { REPLY } else { ACK },
        arguments: Vec::new(),
        payload: value.unwrap_or_default(),
    })
}

fn malformed(what: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, format!("DTX: {what}"))
}

fn word(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn arguments(aux: &[u8]) -> Option<Vec<Vec<u8>>> {
    let mut out = Vec::new();
    let mut at = if aux.is_empty() { 0 } else { AUX_HEADER };
    while at < aux.len() {
        let kind = word(aux, at)? & 0xFF;
        at += 4;
        at += match kind {
            0x0a => 0,
            0x01 | 0x02 => {
                let len = word(aux, at)? as usize;
                let bytes = aux.get(at + 4..(at + 4).checked_add(len)?)?;
                if kind == 0x02 {
                    out.push(bytes.to_vec());
                }
                4 + len
            }
            0x03 => 4,
            0x06 | 0x09 => 8,
            _ => return None,
        };
    }
    (at == aux.len()).then_some(out)
}

/// Reads one message, putting its fragments together. The first of several fragments is a header alone.
pub async fn read<R: AsyncRead + Unpin>(stream: &mut R) -> std::io::Result<Message> {
    let mut body = Vec::new();
    let head = loop {
        let mut head = [0u8; HEADER];
        stream.read_exact(&mut head).await?;
        let (fragment, fragments, length) = fragment_of(&head)?;
        if fragments > 1 && fragment == 0 {
            continue;
        }
        if body.len() + length > LARGEST {
            return Err(malformed("a message longer than any the device sends"));
        }
        let start = body.len();
        body.resize(start + length, 0);
        stream.read_exact(&mut body[start..]).await?;
        if u32::from(fragment) + 1 >= u32::from(fragments) {
            break head;
        }
    };
    message(&head, &body)
}

/// The first whole message at the start of `bytes` and how many bytes it took, or `None` while part of it is still
/// to come.
pub fn parse(bytes: &[u8]) -> std::io::Result<Option<(Message, usize)>> {
    let mut at = 0;
    let mut parts = Vec::new();
    let head = loop {
        let Some(head) = bytes.get(at..at + HEADER) else {
            return Ok(None);
        };
        let (fragment, fragments, length) = fragment_of(head)?;
        at += HEADER;
        if fragments > 1 && fragment == 0 {
            continue;
        }
        if bytes.len() < at + length {
            return Ok(None);
        }
        parts.push(at..at + length);
        at += length;
        if parts.iter().map(|p| p.len()).sum::<usize>() > LARGEST {
            return Err(malformed("a message longer than any the device sends"));
        }
        if u32::from(fragment) + 1 >= u32::from(fragments) {
            break head;
        }
    };
    let body: Vec<u8> = parts
        .into_iter()
        .flat_map(|p| bytes[p].iter().copied())
        .collect();
    Ok(Some((message(head, &body)?, at)))
}

fn fragment_of(head: &[u8]) -> std::io::Result<(u16, u16, usize)> {
    if word(head, 0) != Some(MAGIC) || word(head, 4) != Some(HEADER as u32) {
        return Err(malformed("not a message header"));
    }
    Ok((
        u16::from_le_bytes([head[8], head[9]]),
        u16::from_le_bytes([head[10], head[11]]),
        word(head, 12).unwrap_or_default() as usize,
    ))
}

fn message(head: &[u8], body: &[u8]) -> std::io::Result<Message> {
    let field = |at| word(head, at).unwrap_or_default();
    let (aux_len, total) = match (word(body, 4), word(body, 8)) {
        (Some(aux), Some(total)) => (aux as usize, total as usize),
        _ => return Err(malformed("a message with no payload header")),
    };
    let (Some(aux), Some(payload)) = (
        body.get(PAYLOAD_HEADER..PAYLOAD_HEADER + aux_len),
        body.get(PAYLOAD_HEADER + aux_len..PAYLOAD_HEADER + total.max(aux_len)),
    ) else {
        return Err(malformed("lengths that pass the end of the message"));
    };
    Ok(Message {
        identifier: field(16),
        conversation: field(20),
        channel: field(24) as i32,
        expects_reply: field(28) == 1,
        kind: body[0],
        arguments: arguments(aux).ok_or_else(|| malformed("arguments that do not parse"))?,
        payload: payload.to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn parsed(bytes: &[u8]) -> std::io::Result<Message> {
        read(&mut &bytes[..]).await
    }

    #[tokio::test]
    async fn a_call_reads_back_with_its_selector_and_arguments() {
        let sent = call(
            7,
            "processDataFromHost:",
            vec![axp::archive(&Plain::Data(vec![1, 2, 3]))],
            false,
        );
        assert_eq!(&sent[..4], [0x79, 0x5B, 0x3D, 0x1F]);
        assert_eq!(word(&sent, 12), Some((sent.len() - HEADER) as u32));
        let message = parsed(&sent).await.unwrap();
        assert_eq!(
            (message.identifier, message.conversation, message.channel),
            (7, 0, 0)
        );
        assert_eq!((message.kind, message.expects_reply), (CALL, false));
        assert_eq!(message.selector().as_deref(), Some("processDataFromHost:"));
        assert_eq!(
            message
                .arguments
                .iter()
                .map(|a| axp::read(a))
                .collect::<Vec<_>>(),
            [Some(axp::Ax::Data(vec![1, 2, 3]))]
        );
    }

    #[tokio::test]
    async fn a_call_with_no_arguments_has_no_argument_block_and_can_ask_for_a_reply() {
        let sent = call(2, "deviceAPIVersion", Vec::new(), true);
        assert_eq!(word(&sent, HEADER + 4), Some(0));
        let message = parsed(&sent).await.unwrap();
        assert!(message.expects_reply && message.arguments.is_empty());
    }

    #[tokio::test]
    async fn a_reply_carries_the_identifier_the_next_conversation_index_and_the_value() {
        let asked = parsed(&call(41, "hostAPIVersion", Vec::new(), true))
            .await
            .unwrap();
        let answer = parsed(&reply(&asked, Some(axp::archive(&Plain::Int(7)))))
            .await
            .unwrap();
        assert_eq!((answer.identifier, answer.conversation), (41, 1));
        assert_eq!((answer.kind, answer.expects_reply), (REPLY, false));
        assert_eq!(axp::read(&answer.payload), Some(axp::Ax::Int(7)));
        assert_eq!(answer.selector(), None);

        let ack = parsed(&reply(&asked, None)).await.unwrap();
        assert_eq!((ack.kind, ack.conversation), (ACK, 1));
        assert!(ack.payload.is_empty());
    }

    #[tokio::test]
    async fn a_message_in_fragments_is_put_together() {
        let whole = call(
            9,
            "processDataFromRemoteDevice:",
            vec![vec![0xAB; 300]],
            true,
        );
        let body = &whole[HEADER..];
        let header = |fragment: u16, length: usize| {
            let mut head = whole[..HEADER].to_vec();
            head[8..10].copy_from_slice(&fragment.to_le_bytes());
            head[10..12].copy_from_slice(&3_u16.to_le_bytes());
            head[12..16].copy_from_slice(&(length as u32).to_le_bytes());
            head
        };
        let mut sent = header(0, body.len());
        sent.extend(header(1, 100));
        sent.extend(&body[..100]);
        sent.extend(header(2, body.len() - 100));
        sent.extend(&body[100..]);
        sent.extend(&whole);
        let mut stream = &sent[..];
        let first = read(&mut stream).await.unwrap();
        assert_eq!(first, parsed(&whole).await.unwrap());
        assert_eq!(first.arguments, [vec![0xAB; 300]]);
        assert_eq!(read(&mut stream).await.unwrap(), first);

        let ends = sent.len() - whole.len();
        for cut in 0..ends {
            assert!(parse(&sent[..cut]).unwrap().is_none(), "cut at {cut}");
        }
        let (again, used) = parse(&sent).unwrap().unwrap();
        assert_eq!((again, used), (first, ends));
        assert!(parse(&sent[..HEADER]).unwrap().is_none());
        assert!(parse(&[0xFF; HEADER]).is_err());
    }

    #[tokio::test]
    async fn bytes_that_are_no_message_are_an_error_and_never_a_panic() {
        let good = call(1, "x", vec![vec![1, 2, 3]], false);
        for cut in 0..good.len() {
            assert!(parsed(&good[..cut]).await.is_err(), "cut at {cut}");
        }
        for at in [0, 4, HEADER + 4, HEADER + 8, HEADER + PAYLOAD_HEADER + 20] {
            let mut bad = good.clone();
            bad[at..at + 4].copy_from_slice(&0xFFFF_FF00_u32.to_le_bytes());
            assert!(parsed(&bad).await.is_err(), "bad word at {at}");
        }
        let mut huge = good.clone();
        huge[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(parsed(&huge).await.is_err());
        let mut none = good;
        none[10..12].copy_from_slice(&0_u16.to_le_bytes());
        assert!(parsed(&none).await.is_ok());
    }
}
