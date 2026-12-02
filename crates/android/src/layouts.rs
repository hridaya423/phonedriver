//! The layout files inside an app's package (decision D495): each view an XML layout declares, with the line it is
//! on, read from the compiled XML (`res/layout*/*.xml`) and the resource table (`resources.arsc`) of the app's APK.
//! aapt2 keeps every element's source line in the binary XML (it is the number in "Binary XML file line #7"), and
//! the resource table turns an `@id/save` reference into its name and an `@string/title` into its text.

use std::collections::HashMap;
use std::io::{Cursor, Read};

const ANDROID_NS: &str = "http://schemas.android.com/apk/res/android";

const RES_STRING_POOL: u16 = 0x0001;
const RES_TABLE: u16 = 0x0002;
const RES_XML: u16 = 0x0003;
const RES_XML_START_ELEMENT: u16 = 0x0102;
const RES_TABLE_PACKAGE: u16 = 0x0200;
const RES_TABLE_TYPE: u16 = 0x0201;

const TYPE_REFERENCE: u8 = 0x01;
const TYPE_STRING: u8 = 0x03;
const TYPE_DIMENSION: u8 = 0x05;
const TYPE_INT_DEC: u8 = 0x10;
const TYPE_INT_HEX: u8 = 0x11;

/// What an attribute's value is.
#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    Str(String),
    Ref(u32),
    Dim(f32, Unit),
    Int(i32),
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Px,
    Dp,
    Sp,
    Other,
}

/// One element of a layout file.
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutView {
    /// The file inside the package: `res/layout/shop.xml`.
    pub file: String,
    pub line: u32,
    /// The element's tag: `Button`, `com.example.Gauge`.
    pub tag: String,
    /// The name its `android:id` gives, without the package: `pay`.
    pub id: Option<String>,
    /// Its `android:text`, spelled out when it is a string resource.
    pub text: Option<String>,
    /// The attributes in the `android` namespace, by name.
    pub attrs: Vec<(String, Val)>,
}

impl LayoutView {
    pub fn attr(&self, name: &str) -> Option<&Val> {
        self.attrs.iter().find(|(n, _)| n == name).map(|(_, v)| v)
    }
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn pool(b: &[u8], at: usize) -> Option<Vec<String>> {
    if u16_at(b, at)? != RES_STRING_POOL {
        return None;
    }
    let header = usize::from(u16_at(b, at + 2)?);
    let count = u32_at(b, at + 8)? as usize;
    let utf8 = u32_at(b, at + 16)? & (1 << 8) != 0;
    let strings = at + u32_at(b, at + 20)? as usize;
    let mut out = Vec::with_capacity(count.min(1 << 16));
    for i in 0..count {
        let mut p = strings + u32_at(b, at + header + 4 * i)? as usize;
        if utf8 {
            let len = |p: &mut usize| -> Option<usize> {
                let first = *b.get(*p)? as usize;
                *p += 1;
                if first & 0x80 != 0 {
                    let second = *b.get(*p)? as usize;
                    *p += 1;
                    Some(((first & 0x7f) << 8) | second)
                } else {
                    Some(first)
                }
            };
            let _chars = len(&mut p)?;
            let bytes = len(&mut p)?;
            out.push(String::from_utf8_lossy(b.get(p..p + bytes)?).into_owned());
        } else {
            let first = usize::from(u16_at(b, p)?);
            p += 2;
            let chars = if first & 0x8000 != 0 {
                let second = usize::from(u16_at(b, p)?);
                p += 2;
                ((first & 0x7fff) << 16) | second
            } else {
                first
            };
            let units: Vec<u16> = (0..chars)
                .map(|k| u16_at(b, p + 2 * k))
                .collect::<Option<_>>()?;
            out.push(String::from_utf16_lossy(&units));
        }
    }
    Some(out)
}

/// The names of the `id` resources and the texts of the `string` resources in the default configuration.
#[derive(Debug, Default)]
pub struct Resources {
    pub ids: HashMap<u32, String>,
    pub strings: HashMap<u32, String>,
}

impl Resources {
    pub fn parse(table: &[u8]) -> Option<Resources> {
        if u16_at(table, 0)? != RES_TABLE {
            return None;
        }
        let mut at = usize::from(u16_at(table, 2)?);
        let values = pool(table, at)?;
        at += u32_at(table, at + 4)? as usize;
        let mut out = Resources::default();
        while at + 8 <= table.len() {
            let size = u32_at(table, at + 4)? as usize;
            if u16_at(table, at)? == RES_TABLE_PACKAGE {
                out.package(&table[at..(at + size).min(table.len())], &values);
            }
            if size == 0 {
                break;
            }
            at += size;
        }
        Some(out)
    }

    fn package(&mut self, p: &[u8], values: &[String]) -> Option<()> {
        let package_id = u32_at(p, 8)? << 24;
        let types = pool(p, u32_at(p, 268)? as usize)?;
        let keys = pool(p, u32_at(p, 276)? as usize)?;
        let mut at = usize::from(u16_at(p, 2)?);
        while at + 8 <= p.len() {
            let size = u32_at(p, at + 4)? as usize;
            if size == 0 {
                break;
            }
            if u16_at(p, at)? == RES_TABLE_TYPE {
                let chunk = &p[at..(at + size).min(p.len())];
                let type_id = u32::from(*chunk.get(8)?);
                let flags = *chunk.get(9)?;
                let name = types.get(type_id as usize - 1).map(String::as_str);
                let config_size = u32_at(chunk, 20)? as usize;
                let default_config = chunk.get(24..20 + config_size)?.iter().all(|&b| b == 0);
                if default_config && matches!(name, Some("id" | "string")) {
                    self.entries(
                        chunk,
                        flags,
                        package_id | type_id << 16,
                        name == Some("id"),
                        &keys,
                        values,
                    );
                }
            }
            at += size;
        }
        Some(())
    }

    fn entries(
        &mut self,
        chunk: &[u8],
        flags: u8,
        base: u32,
        ids: bool,
        keys: &[String],
        values: &[String],
    ) -> Option<()> {
        let count = u32_at(chunk, 12)? as usize;
        let start = u32_at(chunk, 16)? as usize;
        let header = usize::from(u16_at(chunk, 2)?);
        for i in 0..count {
            let (index, offset) = if flags & 1 != 0 {
                let packed = u32_at(chunk, header + 4 * i)?;
                ((packed & 0xffff) as usize, (packed >> 16) as usize * 4)
            } else {
                let offset = u32_at(chunk, header + 4 * i)?;
                if offset == u32::MAX {
                    continue;
                }
                (i, offset as usize)
            };
            let e = start + offset;
            let entry_size = usize::from(u16_at(chunk, e)?);
            let key = u32_at(chunk, e + 4)? as usize;
            let id = base | index as u32;
            if ids {
                self.ids.insert(id, keys.get(key)?.clone());
            } else if u16_at(chunk, e + 2)? & 1 == 0
                && *chunk.get(e + entry_size + 3)? == TYPE_STRING
            {
                let at = u32_at(chunk, e + entry_size + 4)? as usize;
                self.strings.insert(id, values.get(at)?.clone());
            }
        }
        Some(())
    }
}

/// Every element of every layout in the APK, and the table that names what they refer to.
pub fn read(apk: &[u8]) -> Result<Vec<LayoutView>, String> {
    let mut zip = zip::ZipArchive::new(Cursor::new(apk)).map_err(|e| format!("not an APK: {e}"))?;
    let mut table = Vec::new();
    zip.by_name("resources.arsc")
        .map_err(|_| "the APK has no resource table".to_string())?
        .read_to_end(&mut table)
        .map_err(|e| e.to_string())?;
    let resources = Resources::parse(&table).ok_or("the resource table is not readable")?;
    let names: Vec<String> = zip
        .file_names()
        .filter_map(Result::ok)
        .filter(|n| n.starts_with("res/layout") && n.ends_with(".xml"))
        .map(|n| n.into_owned())
        .collect();
    let mut views = Vec::new();
    for name in names {
        let mut xml = Vec::new();
        let mut entry = zip.by_name(&name).map_err(|e| format!("{name}: {e}"))?;
        entry
            .read_to_end(&mut xml)
            .map_err(|e| format!("{name}: {e}"))?;
        drop(entry);
        xml_views(&xml, &name, &resources, &mut views);
    }
    views.sort_by(|a, b| (&a.file, a.line).cmp(&(&b.file, b.line)));
    Ok(views)
}

fn dimension(data: u32) -> Val {
    const RADIX: [f32; 4] = [0.003_906_25, 3.051_758e-5, 1.192_093e-7, 4.656_613e-10];
    let value = (data & 0xffff_ff00) as i32 as f32 * RADIX[((data >> 4) & 3) as usize];
    let unit = match data & 0xf {
        0 => Unit::Px,
        1 => Unit::Dp,
        2 => Unit::Sp,
        _ => Unit::Other,
    };
    Val::Dim(value, unit)
}

fn xml_views(b: &[u8], file: &str, res: &Resources, out: &mut Vec<LayoutView>) -> Option<()> {
    if u16_at(b, 0)? != RES_XML {
        return None;
    }
    let mut at = usize::from(u16_at(b, 2)?);
    let mut strings = Vec::new();
    while at + 8 <= b.len() {
        let kind = u16_at(b, at)?;
        let size = u32_at(b, at + 4)? as usize;
        if size == 0 {
            break;
        }
        if kind == RES_STRING_POOL {
            strings = pool(b, at)?;
        } else if kind == RES_XML_START_ELEMENT {
            let line = u32_at(b, at + 8)?;
            let ext = at + 16;
            let tag = strings.get(u32_at(b, ext + 4)? as usize)?.clone();
            let first = ext + usize::from(u16_at(b, ext + 8)?);
            let each = usize::from(u16_at(b, ext + 10)?);
            let mut view = LayoutView {
                file: file.to_string(),
                line,
                tag,
                id: None,
                text: None,
                attrs: Vec::new(),
            };
            for i in 0..usize::from(u16_at(b, ext + 12)?) {
                let a = first + each * i;
                let ns = u32_at(b, a)? as i32;
                if ns < 0 || strings.get(ns as usize).map(String::as_str) != Some(ANDROID_NS) {
                    continue;
                }
                let name = strings.get(u32_at(b, a + 4)? as usize)?.clone();
                let kind = *b.get(a + 15)?;
                let data = u32_at(b, a + 16)?;
                let val = match kind {
                    TYPE_STRING => Val::Str(strings.get(data as usize)?.clone()),
                    TYPE_REFERENCE => Val::Ref(data),
                    TYPE_DIMENSION => dimension(data),
                    TYPE_INT_DEC | TYPE_INT_HEX => Val::Int(data as i32),
                    _ => Val::Other,
                };
                view.attrs.push((name, val));
            }
            view.id = match view.attr("id") {
                Some(Val::Ref(r)) => res.ids.get(r).cloned(),
                _ => None,
            };
            view.text = match view.attr("text") {
                Some(Val::Str(s)) => Some(s.clone()),
                Some(Val::Ref(r)) => res.strings.get(r).cloned(),
                _ => None,
            };
            out.push(view);
        }
        at += size;
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const APK: &[u8] = include_bytes!("../tests/fixtures/views/views.apk");

    fn views() -> Vec<LayoutView> {
        read(APK).unwrap()
    }

    fn find<'a>(v: &'a [LayoutView], file: &str, id: &str) -> &'a LayoutView {
        v.iter()
            .find(|x| x.file == file && x.id.as_deref() == Some(id))
            .unwrap_or_else(|| panic!("{file} {id} in {v:#?}"))
    }

    #[test]
    fn an_element_has_the_line_its_tag_is_on_and_the_name_of_its_id() {
        let v = views();
        let title = find(&v, "res/layout/shop.xml", "title");
        assert_eq!((title.tag.as_str(), title.line), ("TextView", 7));
        assert_eq!(find(&v, "res/layout/shop.xml", "pay").line, 13);
        assert_eq!(find(&v, "res/layout/shop.xml", "share").line, 19);
        assert_eq!(find(&v, "res/layout/shop.xml", "note").line, 24);
        assert_eq!(find(&v, "res/layout/cart.xml", "pay").line, 6);
        let root = v
            .iter()
            .find(|x| x.file == "res/layout/shop.xml" && x.line == 2);
        assert_eq!(root.map(|r| r.tag.as_str()), Some("LinearLayout"));
    }

    #[test]
    fn a_string_resource_is_spelled_out_and_a_literal_stays() {
        let v = views();
        assert_eq!(
            find(&v, "res/layout/shop.xml", "title").text.as_deref(),
            Some("Shop")
        );
        assert_eq!(
            find(&v, "res/layout/shop.xml", "pay").text.as_deref(),
            Some("Pay")
        );
        assert_eq!(find(&v, "res/layout/shop.xml", "share").text, None);
    }

    #[test]
    fn a_size_in_dp_is_kept_with_its_unit() {
        let v = views();
        let pay = find(&v, "res/layout/shop.xml", "pay");
        assert_eq!(pay.attr("layout_width"), Some(&Val::Dim(24.0, Unit::Dp)));
        assert_eq!(pay.attr("layout_height"), Some(&Val::Int(-2)));
        assert_eq!(
            find(&v, "res/layout/shop.xml", "note").attr("hint"),
            Some(&Val::Str("Note".into()))
        );
    }

    #[test]
    fn something_that_is_not_an_apk_says_so() {
        assert!(read(b"nope").unwrap_err().contains("not an APK"));
    }
}
