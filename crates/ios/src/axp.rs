//! The keyed archives `com.apple.accessibility.axAuditDaemon.remoteAXService` speaks (decision D143): requests as
//! `AXPTranslatorRequest`, answers and pushes as `AXPTranslatorResponse`.
//!
//! The classes, their keys and the attribute numbers are as DIYgod/pinky (Apache-2.0, commit `f7b64a5e`, `axp.go`
//! and `rax.go`) read them from an iPhone on iOS 27.0.1.

use plist::{Dictionary, Uid, Value};

/// One element on the device. Pinky found the pair of process and object the same in walks, pushes and later
/// sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Element {
    pub pid: u64,
    pub object: u64,
    pub application: bool,
}

/// What an archive holds, as far as the service uses it.
#[derive(Debug, Clone, PartialEq)]
pub enum Ax {
    Null,
    Bool(bool),
    Int(i64),
    Real(f64),
    Text(String),
    Data(Vec<u8>),
    List(Vec<Ax>),
    Map(Vec<(Ax, Ax)>),
    /// An `NSValue`: a rectangle as `x, y, w, h`, a point as `x, y`, a range as `location, length`.
    Numbers(Vec<f64>),
    Element(Element),
    Response(Box<Response>),
    /// An object of a class this reader does not know, by its class name.
    Other(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    /// The type of the request this answers; 11 for a tree the device sends unasked.
    pub request: u64,
    pub attribute: u64,
    pub result: Ax,
    pub about: Option<Element>,
    pub notification: u64,
    /// The element a notification is about.
    pub noted: Option<Element>,
    pub error: i64,
}

impl Ax {
    pub fn text(&self) -> Option<&str> {
        match self {
            Ax::Text(s) => Some(s),
            _ => None,
        }
    }

    pub fn number(&self) -> Option<f64> {
        match *self {
            Ax::Int(n) => Some(n as f64),
            Ax::Real(n) => Some(n),
            Ax::Bool(b) => Some(f64::from(u8::from(b))),
            _ => None,
        }
    }

    pub fn unsigned(&self) -> u64 {
        match *self {
            Ax::Int(n) => n as u64,
            Ax::Bool(b) => u64::from(b),
            _ => 0,
        }
    }

    pub fn list(&self) -> &[Ax] {
        match self {
            Ax::List(items) => items,
            _ => &[],
        }
    }

    /// The value under `key` of a dictionary, whose keys come as text or as numbers.
    pub fn get(&self, key: &str) -> Option<&Ax> {
        let Ax::Map(entries) = self else {
            return None;
        };
        entries
            .iter()
            .find(|(k, _)| match k {
                Ax::Text(s) => s == key,
                Ax::Int(n) => n.to_string() == key,
                _ => false,
            })
            .map(|(_, v)| v)
    }
}

/// A value to archive: what the requests and the DTX arguments of the session are made of.
#[derive(Debug, Clone, PartialEq)]
pub enum Plain<'a> {
    Bool(bool),
    Int(u64),
    Text(&'a str),
    Data(Vec<u8>),
    Array(Vec<Plain<'a>>),
    Dictionary(Vec<(&'a str, Plain<'a>)>),
}

struct Archive {
    objects: Vec<Value>,
}

fn uid(index: usize) -> Value {
    Value::Uid(Uid::new(index as u64))
}

impl Archive {
    fn new() -> Archive {
        Archive {
            objects: vec![Value::String("$null".into())],
        }
    }

    fn add(&mut self, object: Value) -> Value {
        self.objects.push(object);
        uid(self.objects.len() - 1)
    }

    fn class(&mut self, name: &str) -> Value {
        let mut class = Dictionary::new();
        class.insert("$classname".into(), name.into());
        class.insert(
            "$classes".into(),
            Value::Array(vec![name.into(), "NSObject".into()]),
        );
        let class = Value::Dictionary(class);
        match self.objects.iter().position(|o| *o == class) {
            Some(at) => uid(at),
            None => self.add(class),
        }
    }

    fn plain(&mut self, value: &Plain) -> Value {
        let object = match value {
            Plain::Bool(b) => Value::Boolean(*b),
            Plain::Int(n) => Value::Integer((*n).into()),
            Plain::Text(s) => Value::String((*s).into()),
            Plain::Data(bytes) => Value::Data(bytes.clone()),
            Plain::Array(items) => {
                let items = items.iter().map(|item| self.plain(item)).collect();
                let mut array = Dictionary::new();
                array.insert("NS.objects".into(), Value::Array(items));
                array.insert("$class".into(), self.class("NSArray"));
                Value::Dictionary(array)
            }
            Plain::Dictionary(entries) => {
                let keys = entries
                    .iter()
                    .map(|(key, _)| self.add(Value::String((*key).into())))
                    .collect();
                let values = entries.iter().map(|(_, v)| self.plain(v)).collect();
                let mut dictionary = Dictionary::new();
                dictionary.insert("NS.keys".into(), Value::Array(keys));
                dictionary.insert("NS.objects".into(), Value::Array(values));
                dictionary.insert("$class".into(), self.class("NSDictionary"));
                Value::Dictionary(dictionary)
            }
        };
        self.add(object)
    }

    fn finish(self, root: Value) -> Vec<u8> {
        let mut top = Dictionary::new();
        top.insert("$archiver".into(), "NSKeyedArchiver".into());
        top.insert("$version".into(), 100_000.into());
        let mut names = Dictionary::new();
        names.insert("root".into(), root);
        top.insert("$top".into(), Value::Dictionary(names));
        top.insert("$objects".into(), Value::Array(self.objects));
        let mut out = Vec::new();
        Value::Dictionary(top)
            .to_writer_binary(&mut out)
            .expect("a Vec takes every write");
        out
    }
}

/// The archive of one plain value, as a DTX argument or payload carries it.
pub fn archive(value: &Plain) -> Vec<u8> {
    let mut archive = Archive::new();
    let root = archive.plain(value);
    archive.finish(root)
}

/// The archive of an `AXPTranslatorRequest` of type `kind`, as Xcode's cached-tree client (type 2) sends it.
pub fn request(
    kind: u64,
    attribute: u64,
    about: Option<Element>,
    parameters: Option<&Plain>,
) -> Vec<u8> {
    let mut archive = Archive::new();
    let root = archive.add(Value::Boolean(false));
    let mut request = Dictionary::new();
    request.insert("requestType".into(), kind.into());
    request.insert("attributeType".into(), attribute.into());
    request.insert("actionType".into(), 0.into());
    request.insert("clientType".into(), 2.into());
    let translation = match about {
        Some(element) => {
            let mut object = Dictionary::new();
            object.insert("pid".into(), element.pid.into());
            object.insert("objectID".into(), archive.add(element.object.into()));
            object.insert("isApplicationElement".into(), element.application.into());
            object.insert("didPopuldateAppInfo".into(), false.into());
            object.insert("bridgeDelegateToken".into(), uid(0));
            object.insert("rawElementData".into(), uid(0));
            object.insert("$class".into(), archive.class("AXPTranslationObject"));
            archive.add(Value::Dictionary(object))
        }
        None => uid(0),
    };
    request.insert("translation".into(), translation);
    let parameters = match parameters {
        Some(parameters) => archive.plain(parameters),
        None => uid(0),
    };
    request.insert("parameters".into(), parameters);
    request.insert("$class".into(), archive.class("AXPTranslatorRequest"));
    archive.objects[1] = Value::Dictionary(request);
    archive.finish(root)
}

/// Pinky's bound on how deep an archive's objects may nest: an object can name itself.
const DEPTH: usize = 200;

struct Reader<'a> {
    objects: &'a [Value],
}

impl Reader<'_> {
    fn value(&self, value: &Value, depth: usize) -> Ax {
        if depth > DEPTH {
            return Ax::Null;
        }
        match value {
            Value::Uid(uid) => match uid.get() {
                0 => Ax::Null,
                at => self
                    .objects
                    .get(at as usize)
                    .map_or(Ax::Null, |object| self.value(object, depth + 1)),
            },
            Value::Boolean(b) => Ax::Bool(*b),
            Value::Integer(n) => Ax::Int(
                n.as_signed()
                    .or_else(|| n.as_unsigned().map(|n| n as i64))
                    .unwrap_or_default(),
            ),
            Value::Real(n) => Ax::Real(*n),
            Value::String(s) => Ax::Text(s.clone()),
            Value::Data(bytes) => Ax::Data(bytes.clone()),
            Value::Dictionary(fields) => self.instance(fields, depth),
            _ => Ax::Null,
        }
    }

    fn instance(&self, fields: &Dictionary, depth: usize) -> Ax {
        let class = fields
            .get("$class")
            .and_then(Value::as_uid)
            .and_then(|uid| self.objects.get(uid.get() as usize))
            .and_then(Value::as_dictionary)
            .and_then(|class| class.get("$classname"))
            .and_then(Value::as_string)
            .unwrap_or_default();
        let field = |key: &str| {
            fields
                .get(key)
                .map_or(Ax::Null, |value| self.value(value, depth + 1))
        };
        let items = |key: &str| -> Vec<Ax> {
            fields
                .get(key)
                .and_then(Value::as_array)
                .map(|items| items.iter().map(|v| self.value(v, depth + 1)).collect())
                .unwrap_or_default()
        };
        match class {
            "AXPTranslatorResponse" => Ax::Response(Box::new(Response {
                request: field("associatedRequestType").unsigned(),
                attribute: field("attribute").unsigned(),
                result: field("resultData"),
                about: match field("associatedTranslationObject") {
                    Ax::Element(element) => Some(element),
                    _ => None,
                },
                notification: field("notification").unsigned(),
                noted: match field("associatedNotificationObject") {
                    Ax::Element(element) => Some(element),
                    _ => None,
                },
                error: field("error").unsigned() as i64,
            })),
            "AXPTranslationObject" => Ax::Element(Element {
                pid: field("pid").unsigned(),
                object: field("objectID").unsigned(),
                application: field("isApplicationElement") == Ax::Bool(true),
            }),
            "NSDictionary" | "NSMutableDictionary" => Ax::Map(
                items("NS.keys")
                    .into_iter()
                    .zip(items("NS.objects"))
                    .collect(),
            ),
            "NSArray"
            | "NSMutableArray"
            | "NSSet"
            | "NSMutableSet"
            | "NSOrderedSet"
            | "NSMutableOrderedSet" => Ax::List(items("NS.objects")),
            "NSString" | "NSMutableString" => field("NS.string"),
            "NSAttributedString" | "NSMutableAttributedString" => field("NSString"),
            "NSData" | "NSMutableData" => field("NS.data"),
            "NSValue" => {
                let written = ["NS.rectval", "NS.pointval"]
                    .iter()
                    .find_map(|key| fields.get(key).map(|v| self.value(v, depth + 1)));
                match written {
                    Some(Ax::Text(text)) => Ax::Numbers(numbers(&text)),
                    _ => Ax::Numbers(
                        ["NS.rangeval.location", "NS.rangeval.length"]
                            .iter()
                            .filter_map(|key| field(key).number())
                            .collect(),
                    ),
                }
            }
            other => Ax::Other(other.to_string()),
        }
    }
}

/// The numbers of `{{16, 200}, {361, 44}}`, in the order written.
fn numbers(text: &str) -> Vec<f64> {
    text.split(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E')))
        .filter_map(|part| part.parse().ok())
        .collect()
}

/// Reads a keyed archive. `None` when the bytes are not one.
pub fn read(bytes: &[u8]) -> Option<Ax> {
    let top = Value::from_reader(std::io::Cursor::new(bytes)).ok()?;
    let top = top.as_dictionary()?;
    let objects = top.get("$objects")?.as_array()?;
    let root = top.get("$top")?.as_dictionary()?.get("root")?;
    Some(Reader { objects }.value(root, 0))
}

#[cfg(any(test, feature = "testing"))]
pub mod fake {
    //! Archives as the device writes them, for a phone that is not there.

    use super::*;

    /// What a fake phone answers with.
    #[derive(Debug, Clone, PartialEq)]
    pub enum Sent {
        Null,
        Bool(bool),
        Int(i64),
        Text(String),
        Rect([f64; 4]),
        Point([f64; 2]),
        Element(Element),
        List(Vec<Sent>),
        /// A dictionary keyed by numbers, as an answer to a request for several attributes is.
        Attributes(Vec<(u64, Sent)>),
        Named(Vec<(String, Sent)>),
        Response(Box<SentResponse>),
    }

    #[derive(Debug, Clone, PartialEq)]
    pub struct SentResponse {
        pub request: u64,
        pub result: Sent,
        pub about: Option<Element>,
    }

    fn put(archive: &mut Archive, sent: &Sent) -> Value {
        let object = match sent {
            Sent::Null => return uid(0),
            Sent::Bool(b) => Value::Boolean(*b),
            Sent::Int(n) => Value::Integer((*n).into()),
            Sent::Text(s) => Value::String(s.clone()),
            Sent::Rect([x, y, w, h]) => {
                let text = archive.add(Value::String(format!("{{{{{x}, {y}}}, {{{w}, {h}}}}}")));
                let mut value = Dictionary::new();
                value.insert("NS.special".into(), 3.into());
                value.insert("NS.rectval".into(), text);
                value.insert("$class".into(), archive.class("NSValue"));
                Value::Dictionary(value)
            }
            Sent::Point([x, y]) => {
                let text = archive.add(Value::String(format!("{{{x}, {y}}}")));
                let mut value = Dictionary::new();
                value.insert("NS.special".into(), 1.into());
                value.insert("NS.pointval".into(), text);
                value.insert("$class".into(), archive.class("NSValue"));
                Value::Dictionary(value)
            }
            Sent::Element(element) => {
                let mut object = Dictionary::new();
                object.insert("pid".into(), element.pid.into());
                object.insert("objectID".into(), archive.add(element.object.into()));
                object.insert("isApplicationElement".into(), element.application.into());
                object.insert("$class".into(), archive.class("AXPTranslationObject"));
                Value::Dictionary(object)
            }
            Sent::List(items) => {
                let items = items.iter().map(|item| put(archive, item)).collect();
                let mut array = Dictionary::new();
                array.insert("NS.objects".into(), Value::Array(items));
                array.insert("$class".into(), archive.class("NSArray"));
                Value::Dictionary(array)
            }
            Sent::Attributes(entries) => {
                let keys = entries
                    .iter()
                    .map(|(key, _)| archive.add((*key).into()))
                    .collect();
                dictionary(archive, keys, entries.iter().map(|(_, v)| v))
            }
            Sent::Named(entries) => {
                let keys = entries
                    .iter()
                    .map(|(key, _)| archive.add(Value::String(key.clone())))
                    .collect();
                dictionary(archive, keys, entries.iter().map(|(_, v)| v))
            }
            Sent::Response(response) => {
                let mut object = Dictionary::new();
                object.insert("associatedRequestType".into(), response.request.into());
                object.insert("attribute".into(), 0.into());
                object.insert("notification".into(), 0.into());
                object.insert("error".into(), 0.into());
                object.insert("resultData".into(), put(archive, &response.result));
                let about = match response.about {
                    Some(element) => put(archive, &Sent::Element(element)),
                    None => uid(0),
                };
                object.insert("associatedTranslationObject".into(), about);
                object.insert("$class".into(), archive.class("AXPTranslatorResponse"));
                Value::Dictionary(object)
            }
        };
        archive.add(object)
    }

    fn dictionary<'a>(
        archive: &mut Archive,
        keys: Vec<Value>,
        values: impl Iterator<Item = &'a Sent>,
    ) -> Value {
        let values = values.map(|v| put(archive, v)).collect();
        let mut dictionary = Dictionary::new();
        dictionary.insert("NS.keys".into(), Value::Array(keys));
        dictionary.insert("NS.objects".into(), Value::Array(values));
        dictionary.insert("$class".into(), archive.class("NSMutableDictionary"));
        Value::Dictionary(dictionary)
    }

    pub fn response(response: SentResponse) -> Vec<u8> {
        let mut archive = Archive::new();
        let root = put(&mut archive, &Sent::Response(Box::new(response)));
        archive.finish(root)
    }

    /// A notification the device sends unasked, as notification 3 names the app arriving in front.
    pub fn notification(notification: u64, noted: Element) -> Vec<u8> {
        let mut archive = Archive::new();
        let mut object = Dictionary::new();
        object.insert("associatedRequestType".into(), 0.into());
        object.insert("attribute".into(), 0.into());
        object.insert("notification".into(), notification.into());
        object.insert("error".into(), 0.into());
        object.insert("resultData".into(), uid(0));
        object.insert("associatedTranslationObject".into(), uid(0));
        let noted = put(&mut archive, &Sent::Element(noted));
        object.insert("associatedNotificationObject".into(), noted);
        object.insert("$class".into(), archive.class("AXPTranslatorResponse"));
        let root = archive.add(Value::Dictionary(object));
        archive.finish(root)
    }
}

#[cfg(test)]
mod tests {
    use super::fake::{Sent, SentResponse};
    use super::*;

    fn objects(archive: &[u8]) -> (Vec<Value>, Value) {
        let top = Value::from_reader(std::io::Cursor::new(archive)).unwrap();
        let top = top.as_dictionary().unwrap();
        assert_eq!(top["$archiver"].as_string(), Some("NSKeyedArchiver"));
        assert_eq!(top["$version"].as_unsigned_integer(), Some(100_000));
        (
            top["$objects"].as_array().unwrap().clone(),
            top["$top"].as_dictionary().unwrap()["root"].clone(),
        )
    }

    fn class_of(objects: &[Value], object: &Value) -> String {
        let class = object.as_dictionary().unwrap()["$class"].as_uid().unwrap();
        objects[class.get() as usize].as_dictionary().unwrap()["$classname"]
            .as_string()
            .unwrap()
            .to_string()
    }

    #[test]
    fn a_request_for_the_app_in_front_names_no_element_and_no_parameters() {
        let (objects, root) = objects(&request(4, 0, None, None));
        assert_eq!(objects[0].as_string(), Some("$null"));
        assert_eq!(root, uid(1));
        let request = objects[1].as_dictionary().unwrap();
        assert_eq!(request["requestType"].as_unsigned_integer(), Some(4));
        assert_eq!(request["attributeType"].as_unsigned_integer(), Some(0));
        assert_eq!(request["actionType"].as_unsigned_integer(), Some(0));
        assert_eq!(request["clientType"].as_unsigned_integer(), Some(2));
        assert_eq!(request["translation"], uid(0));
        assert_eq!(request["parameters"], uid(0));
        assert_eq!(class_of(&objects, &objects[1]), "AXPTranslatorRequest");
    }

    #[test]
    fn a_request_for_attributes_names_the_element_and_the_list() {
        let element = Element {
            pid: 412,
            object: 0xFFFF_FFFF_0000_0001,
            application: false,
        };
        let wanted = Plain::Dictionary(vec![(
            "attributes",
            Plain::Array(vec![Plain::Int(8), Plain::Int(21)]),
        )]);
        let (objects, _) = objects(&request(5, 0, Some(element), Some(&wanted)));
        let at = |v: &Value| objects[v.as_uid().unwrap().get() as usize].clone();
        let request = objects[1].as_dictionary().unwrap();

        let translation = at(&request["translation"]);
        assert_eq!(class_of(&objects, &translation), "AXPTranslationObject");
        let translation = translation.as_dictionary().unwrap();
        assert_eq!(translation["pid"].as_unsigned_integer(), Some(412));
        assert_eq!(
            at(&translation["objectID"]).as_unsigned_integer(),
            Some(0xFFFF_FFFF_0000_0001)
        );
        assert_eq!(
            translation["isApplicationElement"].as_boolean(),
            Some(false)
        );
        assert_eq!(translation["didPopuldateAppInfo"].as_boolean(), Some(false));
        assert_eq!(translation["bridgeDelegateToken"], uid(0));
        assert_eq!(translation["rawElementData"], uid(0));

        let parameters = at(&request["parameters"]);
        assert_eq!(class_of(&objects, &parameters), "NSDictionary");
        let parameters = parameters.as_dictionary().unwrap();
        let keys = parameters["NS.keys"].as_array().unwrap();
        assert_eq!(at(&keys[0]).as_string(), Some("attributes"));
        let list = at(&parameters["NS.objects"].as_array().unwrap()[0]);
        assert_eq!(class_of(&objects, &list), "NSArray");
        let numbers: Vec<u64> = list.as_dictionary().unwrap()["NS.objects"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| at(n).as_unsigned_integer().unwrap())
            .collect();
        assert_eq!(numbers, [8, 21]);
    }

    #[test]
    fn a_plain_value_is_the_root_of_its_archive() {
        let (objects, root) = objects(&archive(&Plain::Bool(true)));
        assert_eq!(objects[root.as_uid().unwrap().get() as usize], true.into());
        assert_eq!(read(&archive(&Plain::Int(7))), Some(Ax::Int(7)));
        assert_eq!(
            read(&archive(&Plain::Text("deviceAPIVersion"))),
            Some(Ax::Text("deviceAPIVersion".into()))
        );
        assert_eq!(
            read(&archive(&Plain::Data(vec![1, 2, 3]))),
            Some(Ax::Data(vec![1, 2, 3]))
        );
        let capabilities =
            Plain::Dictionary(vec![("com.apple.private.DTXConnection", Plain::Int(1))]);
        assert_eq!(
            read(&archive(&capabilities))
                .unwrap()
                .get("com.apple.private.DTXConnection"),
            Some(&Ax::Int(1))
        );
    }

    #[test]
    fn an_answer_reads_back_with_its_element_and_its_attributes_by_number() {
        let button = Element {
            pid: 412,
            object: 77,
            application: false,
        };
        let sent = fake::response(SentResponse {
            request: 5,
            about: Some(button),
            result: Sent::Attributes(vec![
                (33, Sent::Text("Wi-Fi".into())),
                (21, Sent::Rect([16.0, 200.5, 361.0, 44.0])),
                (27, Sent::Bool(true)),
                (61, Sent::Int(9)),
                (8, Sent::List(vec![Sent::Element(button)])),
                (53, Sent::Null),
            ]),
        });
        let Some(Ax::Response(answer)) = read(&sent) else {
            panic!("not a response");
        };
        assert_eq!((answer.request, answer.about), (5, Some(button)));
        assert_eq!(answer.result.get("33"), Some(&Ax::Text("Wi-Fi".into())));
        assert_eq!(
            answer.result.get("21"),
            Some(&Ax::Numbers(vec![16.0, 200.5, 361.0, 44.0]))
        );
        assert_eq!(answer.result.get("27"), Some(&Ax::Bool(true)));
        assert_eq!(answer.result.get("61").map(Ax::unsigned), Some(9));
        assert_eq!(
            answer.result.get("8").unwrap().list(),
            [Ax::Element(button)]
        );
        assert_eq!(answer.result.get("53"), Some(&Ax::Null));
        assert_eq!(answer.result.get("9"), None);
    }

    #[test]
    fn text_classes_and_unknown_ones_read_as_text_and_as_their_name() {
        let mut archive = Archive::new();
        let text = archive.add(Value::String("General".into()));
        let mut attributed = Dictionary::new();
        attributed.insert("NSString".into(), text);
        attributed.insert("$class".into(), archive.class("NSAttributedString"));
        let attributed = archive.add(Value::Dictionary(attributed));
        let mut odd = Dictionary::new();
        odd.insert("$class".into(), archive.class("AXPSomethingNew"));
        let odd = archive.add(Value::Dictionary(odd));
        let mut list = Dictionary::new();
        list.insert("NS.objects".into(), Value::Array(vec![attributed, odd]));
        list.insert("$class".into(), archive.class("NSArray"));
        let root = archive.add(Value::Dictionary(list));
        assert_eq!(
            read(&archive.finish(root)),
            Some(Ax::List(vec![
                Ax::Text("General".into()),
                Ax::Other("AXPSomethingNew".into())
            ]))
        );
    }

    #[test]
    fn an_object_that_holds_itself_ends_instead_of_going_on() {
        let mut archive = Archive::new();
        let mut list = Dictionary::new();
        list.insert("NS.objects".into(), Value::Array(vec![uid(1)]));
        list.insert("$class".into(), uid(2));
        let root = archive.add(Value::Dictionary(list));
        archive.class("NSArray");
        let mut read = read(&archive.finish(root)).unwrap();
        let mut depth = 0;
        while let Ax::List(mut items) = read {
            read = items.pop().unwrap();
            depth += 1;
        }
        assert_eq!(read, Ax::Null);
        assert!(depth <= DEPTH, "{depth}");
    }

    #[test]
    fn bytes_that_are_no_archive_read_as_nothing() {
        assert_eq!(read(b"not a plist"), None);
        let mut out = Vec::new();
        Value::String("bare".into())
            .to_writer_binary(&mut out)
            .unwrap();
        assert_eq!(read(&out), None);
    }
}
