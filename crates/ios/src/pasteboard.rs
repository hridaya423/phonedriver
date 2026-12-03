//! The device's pasteboard through `com.apple.coredevice.pasteboardservice` (decision D144).
//!
//! idevice has a client for it, which writes with `sourceMetadata` null. DIYgod/pinky (Apache-2.0, commit
//! `f7b64a5e`, `pasteboard.go` and its notes) read the daemon's code: it writes local-only exactly when the write
//! names its source, so a write that names none goes out through Universal Clipboard and replaces the clipboards of
//! the person's other devices. Every write here names its source, and what the pasteboard held can be put back.

use idevice::xpc::{Dictionary, XPCObject};
use idevice::{IdeviceError, ReadWrite, RemoteXpcClient};
use phonedriver_core::device::{self, ClipboardOp};
use phonedriver_core::error::Error;

use crate::transport::{self, Tunnel};

pub const SERVICE: &str = "com.apple.coredevice.pasteboardservice";
const GENERAL: &str = "general";
const TEXT: &str = "public.utf8-plain-text";
const WRITER: &str = "phonedriver";
/// The daemon's answer for a pasteboard that holds a password, a Universal Clipboard item or content marked
/// transient: it does not read those out.
const NOT_READ_OUT: i64 = 26006;

/// What the pasteboard held, kept in memory to put back.
#[derive(Debug, Clone, PartialEq)]
pub enum Held {
    Items(XPCObject),
    /// The device would not read it out, so it cannot be put back and is emptied instead.
    NotReadOut,
}

fn pull(policy: &str) -> Dictionary {
    let mut wanted = Dictionary::new();
    wanted.insert(policy.into(), Dictionary::new().into());
    let mut message = Dictionary::new();
    message.insert("command".into(), XPCObject::String("PULL".into()));
    message.insert("pasteboardName".into(), XPCObject::String(GENERAL.into()));
    message.insert("dataPolicy".into(), wanted.into());
    message
}

fn set(items: XPCObject, nonce: &str, write: i64) -> Dictionary {
    let mut source = Dictionary::new();
    source.insert("nonce".into(), XPCObject::String(nonce.into()));
    source.insert("pasteboardName".into(), XPCObject::String(WRITER.into()));
    source.insert("changeCount".into(), XPCObject::Int64(write));
    let mut message = Dictionary::new();
    message.insert("command".into(), XPCObject::String("SET".into()));
    message.insert("pasteboardName".into(), XPCObject::String(GENERAL.into()));
    message.insert("items".into(), items);
    message.insert("sourceMetadata".into(), source.into());
    message
}

fn text_items(text: &str) -> XPCObject {
    let mut bytes = Dictionary::new();
    bytes.insert("data".into(), XPCObject::Data(text.as_bytes().to_vec()));
    let mut data = Dictionary::new();
    data.insert(TEXT.into(), bytes.into());
    let mut item = Dictionary::new();
    item.insert(
        "types".into(),
        XPCObject::Array(vec![XPCObject::String(TEXT.into())]),
    );
    item.insert("data".into(), data.into());
    XPCObject::Array(vec![item.into()])
}

fn refusal(reply: &plist::Value) -> Option<i64> {
    reply
        .as_dictionary()?
        .get("error")?
        .as_dictionary()?
        .get("code")?
        .as_signed_integer()
}

fn board(reply: &plist::Value) -> Result<&plist::Dictionary, IdeviceError> {
    match refusal(reply) {
        Some(code) => Err(IdeviceError::UnexpectedResponse(format!(
            "the pasteboard service answered error {code}"
        ))),
        None => reply
            .as_dictionary()
            .and_then(|reply| reply.get("pasteboard"))
            .and_then(plist::Value::as_dictionary)
            .ok_or_else(|| {
                IdeviceError::UnexpectedResponse("the pasteboard service sent no pasteboard".into())
            }),
    }
}

fn held(reply: &plist::Value) -> Result<Held, IdeviceError> {
    if refusal(reply) == Some(NOT_READ_OUT) {
        return Ok(Held::NotReadOut);
    }
    let items = board(reply)?
        .get("items")
        .cloned()
        .unwrap_or(plist::Value::Array(Vec::new()));
    Ok(Held::Items(items.into()))
}

/// What a read of the pasteboard's text gave.
#[derive(Debug, PartialEq)]
pub enum Text {
    Held(Option<String>),
    /// The device does not read out a password, a Universal Clipboard item or content marked transient.
    Withheld,
}

fn text_of(reply: &plist::Value) -> Result<Text, IdeviceError> {
    if refusal(reply) == Some(NOT_READ_OUT) {
        return Ok(Text::Withheld);
    }
    let text = |item: &plist::Value| {
        let bytes = item
            .as_dictionary()?
            .get("data")?
            .as_dictionary()?
            .get(TEXT)?
            .as_dictionary()?
            .get("data")?
            .as_data()?;
        String::from_utf8(bytes.to_vec()).ok()
    };
    Ok(Text::Held(
        board(reply)?
            .get("items")
            .and_then(plist::Value::as_array)
            .and_then(|items| items.iter().find_map(text)),
    ))
}

/// Whether the pasteboard still holds what `nonce` wrote as its write number `write`.
fn wrote(reply: &plist::Value, nonce: &str, write: i64) -> bool {
    board(reply)
        .ok()
        .and_then(|board| board.get("sourceMetadata"))
        .and_then(plist::Value::as_dictionary)
        .is_some_and(|source| {
            source.get("nonce").and_then(plist::Value::as_string) == Some(nonce)
                && source
                    .get("changeCount")
                    .and_then(plist::Value::as_signed_integer)
                    == Some(write)
        })
}

pub struct Pasteboard<R: ReadWrite> {
    client: RemoteXpcClient<R>,
    nonce: String,
    writes: i64,
}

impl<R: ReadWrite> Pasteboard<R> {
    pub async fn new(stream: R) -> Result<Self, IdeviceError> {
        let mut client = RemoteXpcClient::new(stream).await?;
        client.do_handshake().await?;
        Ok(Pasteboard {
            client,
            nonce: uuid::Uuid::new_v4().to_string().to_uppercase(),
            writes: 0,
        })
    }

    async fn ask(&mut self, message: Dictionary) -> Result<plist::Value, IdeviceError> {
        self.client.send_object(message, true).await?;
        self.client.recv().await
    }

    async fn write(&mut self, items: XPCObject) -> Result<(), IdeviceError> {
        self.writes += 1;
        let reply = self.ask(set(items, &self.nonce, self.writes)).await?;
        board(&reply).map(|_| ())
    }

    /// Everything on the pasteboard with its bytes. An app that lists a type it cannot produce stalls this for
    /// about a minute (pymobiledevice3 saw it with Notes), so a caller bounds it.
    pub async fn hold(&mut self) -> Result<Held, IdeviceError> {
        held(&self.ask(pull("allResolved")).await?)
    }

    pub async fn text(&mut self) -> Result<Text, IdeviceError> {
        text_of(&self.ask(pull("allResolved")).await?)
    }

    pub async fn set_text(&mut self, text: &str) -> Result<(), IdeviceError> {
        self.write(text_items(text)).await
    }

    /// Puts back what `hold` took. A pasteboard something else wrote since this client's last write is left as it
    /// is: the person copied something meanwhile.
    pub async fn put_back(&mut self, held: &Held) -> Result<(), IdeviceError> {
        let now = self.ask(pull("allPromised")).await?;
        if !wrote(&now, &self.nonce, self.writes) {
            return Ok(());
        }
        self.write(match held {
            Held::Items(items) => items.clone(),
            Held::NotReadOut => XPCObject::Array(Vec::new()),
        })
        .await
    }
}

type Socket = Box<dyn ReadWrite>;

/// The connection kept in `slot` to the pasteboard service of `tunnel`, made now when there is none.
pub(crate) async fn dialed<'a>(
    slot: &'a mut Option<Pasteboard<Socket>>,
    tunnel: &Tunnel,
    id: &str,
) -> device::Result<&'a mut Pasteboard<Socket>> {
    if slot.is_none() {
        let lost = |e| transport::classify(&id.to_string(), &e);
        let mut adapter = tunnel.adapter.clone();
        let stream = transport::rsd_stream(&mut adapter, &tunnel.rsd, SERVICE)
            .await
            .map_err(lost)?;
        *slot = Some(Pasteboard::new(stream).await.map_err(lost)?);
    }
    Ok(slot.as_mut().expect("made above"))
}

/// One `clipboard` call. The device closes a connection that sat idle (Pinky's notes), so a call that fails dials
/// once more.
pub(crate) async fn clipboard(
    slot: &mut Option<Pasteboard<Socket>>,
    tunnel: &Tunnel,
    id: &str,
    op: &ClipboardOp,
) -> device::Result<Option<String>> {
    let mut again = true;
    loop {
        let pasteboard = dialed(slot, tunnel, id).await?;
        let done = match op {
            ClipboardOp::Set(text) => pasteboard.set_text(text).await.map(|()| Text::Held(None)),
            ClipboardOp::Get => pasteboard.text().await,
        };
        match done {
            Ok(Text::Held(text)) => return Ok(text),
            Ok(Text::Withheld) => return Err(withheld(id)),
            Err(e) if !again => return Err(transport::classify(&id.to_string(), &e)),
            Err(_) => {
                *slot = None;
                again = false;
            }
        }
    }
}

fn withheld(id: &str) -> Error {
    Error::Refused {
        detail: format!(
            "{id} does not read this clipboard out: it holds a password, an item from another device (Universal Clipboard) or content marked transient (the pasteboard service's error {NOT_READ_OUT})"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(xml: &str) -> plist::Value {
        let whole =
            format!(r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0">{xml}</plist>"#);
        plist::Value::from_reader_xml(whole.as_bytes()).unwrap()
    }

    const BOARD: &str = "<dict><key>command</key><string>PULL_REPLY</string><key>pasteboard</key><dict>\
        <key>items</key><array><dict><key>types</key><array><string>public.utf8-plain-text</string></array>\
        <key>data</key><dict><key>public.utf8-plain-text</key><dict><key>data</key><data>aGVsbG8=</data></dict></dict></dict></array>\
        <key>sourceMetadata</key><dict><key>nonce</key><string>N-1</string><key>pasteboardName</key><string>phonedriver</string>\
        <key>changeCount</key><integer>3</integer></dict></dict></dict>";
    const REFUSED: &str = "<dict><key>error</key><dict><key>code</key><integer>26006</integer>\
        <key>domain</key><string>com.apple.dt.CoreDeviceError</string></dict></dict>";
    const BROKEN: &str =
        "<dict><key>error</key><dict><key>code</key><integer>1000</integer></dict></dict>";

    #[test]
    fn a_write_names_its_source_so_the_device_keeps_it_to_itself() {
        let message = set(text_items("héllo"), "N-1", 4);
        assert_eq!(message["command"].as_string(), Some("SET"));
        assert_eq!(message["pasteboardName"].as_string(), Some("general"));
        let source = message["sourceMetadata"].as_dictionary().unwrap();
        assert_eq!(source["nonce"].as_string(), Some("N-1"));
        assert_eq!(source["pasteboardName"].as_string(), Some("phonedriver"));
        assert_eq!(source["changeCount"].as_signed_integer(), Some(4));
        let item = message["items"].as_array().unwrap()[0]
            .as_dictionary()
            .unwrap();
        assert_eq!(item["types"].as_array().unwrap()[0].as_string(), Some(TEXT));
        let bytes = item["data"].as_dictionary().unwrap()[TEXT]
            .as_dictionary()
            .unwrap();
        assert_eq!(bytes["data"], XPCObject::Data("héllo".as_bytes().to_vec()));
    }

    #[test]
    fn a_read_asks_for_the_general_pasteboard_under_one_policy() {
        let message = pull("allResolved");
        assert_eq!(message["command"].as_string(), Some("PULL"));
        assert_eq!(message["pasteboardName"].as_string(), Some("general"));
        let policy = message["dataPolicy"].as_dictionary().unwrap();
        assert_eq!(policy.keys().collect::<Vec<_>>(), ["allResolved"]);
    }

    #[test]
    fn what_was_held_goes_back_as_the_items_the_device_sent() {
        let Held::Items(items) = held(&reply(BOARD)).unwrap() else {
            panic!("not read");
        };
        let message = set(items, "N-1", 5);
        let item = message["items"].as_array().unwrap()[0]
            .as_dictionary()
            .unwrap();
        let bytes = item["data"].as_dictionary().unwrap()[TEXT]
            .as_dictionary()
            .unwrap();
        assert_eq!(bytes["data"], XPCObject::Data(b"hello".to_vec()));
        assert_eq!(
            text_of(&reply(BOARD)).unwrap(),
            Text::Held(Some("hello".into()))
        );
    }

    #[test]
    fn a_pasteboard_the_device_will_not_read_out_is_held_as_that_and_other_errors_fail() {
        assert_eq!(held(&reply(REFUSED)).unwrap(), Held::NotReadOut);
        assert_eq!(text_of(&reply(REFUSED)).unwrap(), Text::Withheld);
        assert!(held(&reply(BROKEN)).is_err());
        assert!(text_of(&reply(BROKEN)).is_err());
        assert!(held(&reply("<dict/>")).is_err());
    }

    #[test]
    fn only_a_pasteboard_this_client_wrote_last_is_its_own() {
        assert!(wrote(&reply(BOARD), "N-1", 3));
        assert!(!wrote(&reply(BOARD), "N-1", 2));
        assert!(!wrote(&reply(BOARD), "N-2", 3));
        assert!(!wrote(&reply(REFUSED), "N-1", 3));
    }
}
