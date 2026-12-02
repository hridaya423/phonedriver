//! Which packages an app's own code lives in (decision D497): Compose names a file's package by a hash of its name,
//! so the packages of the classes in the app's dex files tell which hash is the app's.

use std::collections::{BTreeSet, HashMap};

fn u32_at(b: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?) as usize)
}

fn descriptors(dex: &[u8]) -> Option<Vec<String>> {
    if dex.get(..4)? != b"dex\n" {
        return None;
    }
    let strings = u32_at(dex, 0x38)?;
    let strings_at = u32_at(dex, 0x3c)?;
    let types = u32_at(dex, 0x40)?;
    let types_at = u32_at(dex, 0x44)?;
    let mut out = Vec::with_capacity(types.min(1 << 18));
    for t in 0..types {
        let string = u32_at(dex, types_at + 4 * t)?;
        if string >= strings {
            return None;
        }
        let mut at = u32_at(dex, strings_at + 4 * string)?;
        while dex.get(at)? & 0x80 != 0 {
            at += 1;
        }
        at += 1;
        let end = at + dex.get(at..)?.iter().position(|&b| b == 0)?;
        let name = String::from_utf8_lossy(&dex[at..end]);
        if name.starts_with('L') && name.ends_with(';') {
            out.push(name.into_owned());
        }
    }
    Some(out)
}

/// Whether the dex file holds a class with this descriptor (`Landroidx/compose/ui/platform/AndroidComposeView;`).
pub fn has(dex: &[u8], descriptor: &str) -> bool {
    descriptors(dex).is_some_and(|d| d.iter().any(|c| c == descriptor))
}

/// The packages, dotted, of the classes whose package is `prefix` or below it.
pub fn packages(dex: &[u8], prefix: &str) -> BTreeSet<String> {
    let slashed = prefix.replace('.', "/");
    descriptors(dex)
        .into_iter()
        .flatten()
        .filter_map(|d| {
            let path = d.strip_prefix('L')?.strip_suffix(';')?;
            let (package, _) = path.rsplit_once('/')?;
            (package == slashed || package.starts_with(&format!("{slashed}/")))
                .then(|| package.replace('/', "."))
        })
        .collect()
}

/// What Compose writes after `#` in a source file's name: the package's hash, as a base-36 number.
pub fn hash(package: &str) -> String {
    let h = package
        .encode_utf16()
        .fold(0i32, |h, c| h.wrapping_mul(31).wrapping_add(i32::from(c)));
    let mut n = u64::from(h.unsigned_abs());
    if n == 0 {
        return "0".into();
    }
    let mut out = Vec::new();
    while n > 0 {
        out.push(b"0123456789abcdefghijklmnopqrstuvwxyz"[(n % 36) as usize]);
        n /= 36;
    }
    out.reverse();
    String::from_utf8_lossy(&out).into_owned()
}

/// What the Compose compiler wrote into the dex files, keyed by group key: the source information of the group a
/// call to `startRestartGroup(key)` or `sourceInformationMarkerStart(composer, key, info)` opens. A key two different
/// strings are written for is left out.
pub fn compose_infos(dexes: &[&[u8]]) -> HashMap<i32, String> {
    let mut found: HashMap<i32, Option<String>> = HashMap::new();
    for dex in dexes {
        for (key, info) in Scan::new(dex).map(Scan::pairs).unwrap_or_default() {
            match found.get(&key) {
                Some(Some(seen)) if *seen != info => {
                    found.insert(key, None);
                }
                Some(_) => {}
                None => {
                    found.insert(key, Some(info));
                }
            }
        }
    }
    found
        .into_iter()
        .filter_map(|(k, v)| v.map(|v| (k, v)))
        .collect()
}

const COMPOSER_KT: &str = "Landroidx/compose/runtime/ComposerKt;";
const COMPOSER: &str = "Landroidx/compose/runtime/Composer;";
const KEY_NEAR: usize = 4;
const INFO_NEAR: usize = 10;

#[derive(Clone, Copy)]
enum Role {
    Information,
    MarkerStart,
    Group,
    Trace,
}

#[derive(Clone, Copy, PartialEq)]
enum Val {
    Int(i32, usize),
    Str(u32),
}

struct Scan<'a> {
    dex: &'a [u8],
    roles: HashMap<u32, Role>,
}

fn uleb(b: &[u8], at: &mut usize) -> Option<usize> {
    let mut out = 0usize;
    let mut shift = 0;
    loop {
        let byte = *b.get(*at)?;
        *at += 1;
        out |= usize::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(out);
        }
        shift += 7;
        if shift > 28 {
            return None;
        }
    }
}

impl<'a> Scan<'a> {
    fn new(dex: &'a [u8]) -> Option<Scan<'a>> {
        if dex.get(..4)? != b"dex\n" {
            return None;
        }
        let mut scan = Scan {
            dex,
            roles: HashMap::new(),
        };
        let methods = u32_at(dex, 0x58)?;
        let methods_at = u32_at(dex, 0x5c)?;
        let types_at = u32_at(dex, 0x44)?;
        for m in 0..methods {
            let at = methods_at + 8 * m;
            let class = usize::from(u16::from_le_bytes(dex.get(at..at + 2)?.try_into().ok()?));
            let class = scan.string(u32_at(dex, types_at + 4 * class)?)?;
            let wanted: &[(&str, &str, Role)] = &[
                (COMPOSER_KT, "sourceInformation", Role::Information),
                (
                    COMPOSER_KT,
                    "sourceInformationMarkerStart",
                    Role::MarkerStart,
                ),
                (COMPOSER_KT, "traceEventStart", Role::Trace),
                (COMPOSER, "startRestartGroup", Role::Group),
                (COMPOSER, "startReplaceGroup", Role::Group),
                (COMPOSER, "startReplaceableGroup", Role::Group),
                (COMPOSER, "startMovableGroup", Role::Group),
                (COMPOSER, "startReusableGroup", Role::Group),
            ];
            if !wanted.iter().any(|(c, _, _)| *c == class) {
                continue;
            }
            let name = scan.string(u32_at(dex, at + 4)?)?;
            if let Some((_, _, role)) = wanted.iter().find(|(c, n, _)| *c == class && *n == name) {
                scan.roles.insert(m as u32, *role);
            }
        }
        Some(scan)
    }

    fn string(&self, index: usize) -> Option<String> {
        let at = u32_at(self.dex, 0x3c)? + 4 * index;
        let mut at = u32_at(self.dex, at)?;
        while self.dex.get(at)? & 0x80 != 0 {
            at += 1;
        }
        at += 1;
        let end = at + self.dex.get(at..)?.iter().position(|&b| b == 0)?;
        Some(String::from_utf8_lossy(&self.dex[at..end]).into_owned())
    }

    fn pairs(self) -> Vec<(i32, String)> {
        let mut out = Vec::new();
        if self.roles.is_empty() {
            return out;
        }
        let dex = self.dex;
        let (Some(classes), Some(classes_at)) = (u32_at(dex, 0x60), u32_at(dex, 0x64)) else {
            return out;
        };
        for c in 0..classes {
            let Some(data) = u32_at(dex, classes_at + 32 * c + 24).filter(|&d| d != 0) else {
                continue;
            };
            let mut at = data;
            let (Some(sf), Some(inf), Some(dm), Some(vm)) = (
                uleb(dex, &mut at),
                uleb(dex, &mut at),
                uleb(dex, &mut at),
                uleb(dex, &mut at),
            ) else {
                continue;
            };
            for _ in 0..sf + inf {
                if uleb(dex, &mut at).is_none() || uleb(dex, &mut at).is_none() {
                    break;
                }
            }
            for count in [dm, vm] {
                for _ in 0..count {
                    let (Some(_), Some(_), Some(code)) =
                        (uleb(dex, &mut at), uleb(dex, &mut at), uleb(dex, &mut at))
                    else {
                        break;
                    };
                    if code != 0 {
                        self.method(code, &mut out);
                    }
                }
            }
        }
        out
    }

    fn method(&self, code: usize, out: &mut Vec<(i32, String)>) {
        let dex = self.dex;
        let (Some(registers), Some(size)) = (
            dex.get(code..code + 2)
                .map(|b| usize::from(u16::from_le_bytes([b[0], b[1]]))),
            u32_at(dex, code + 12),
        ) else {
            return;
        };
        let Some(raw) = dex.get(code + 16..code + 16 + 2 * size) else {
            return;
        };
        let units: Vec<u16> = raw
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        let mut regs: Vec<Option<Val>> = vec![None; registers + 1];
        let mut group: Option<(i32, usize)> = None;
        let (mut body, mut trace): (Option<String>, Option<i32>) = (None, None);
        let (mut pc, mut n) = (0usize, 0usize);
        while pc < units.len() {
            let Some(step) = decode(&units, pc) else {
                return;
            };
            if let Some((reg, wide)) = step.dest
                && reg < regs.len()
            {
                regs[reg] = None;
                if wide && reg + 1 < regs.len() {
                    regs[reg + 1] = None;
                }
            }
            match step.write {
                Some(Write::Int(reg, v)) if reg < regs.len() => regs[reg] = Some(Val::Int(v, n)),
                Some(Write::Str(reg, i)) if reg < regs.len() => regs[reg] = Some(Val::Str(i)),
                _ => {}
            }
            if let Some((method, args)) = step.invoke
                && let Some(role) = self.roles.get(&method)
            {
                let int = |r: Option<&usize>| match r.and_then(|&r| regs.get(r).copied().flatten())
                {
                    Some(Val::Int(v, at)) if n - at <= KEY_NEAR => Some(v),
                    _ => None,
                };
                let text = |r: Option<&usize>| match r.and_then(|&r| regs.get(r).copied().flatten())
                {
                    Some(Val::Str(i)) => self.string(i as usize),
                    _ => None,
                };
                match role {
                    Role::Group => group = int(args.get(1)).map(|k| (k, n)),
                    Role::MarkerStart => {
                        if let (Some(k), Some(info)) = (int(args.get(1)), text(args.get(2))) {
                            out.push((k, info));
                        }
                    }
                    Role::Information => {
                        let info = text(args.get(1));
                        if body.is_none() {
                            body.clone_from(&info);
                        }
                        if let (Some((k, at)), Some(info)) = (group, info)
                            && n - at <= INFO_NEAR
                        {
                            out.push((k, info));
                            group = None;
                        }
                    }
                    Role::Trace => trace = trace.or(int(args.first())),
                }
            }
            pc += step.width;
            n += 1;
        }
        if let (Some(key), Some(info)) = (trace, body)
            && !out.contains(&(key, info.clone()))
        {
            out.push((key, info));
        }
    }
}

enum Write {
    Int(usize, i32),
    Str(usize, u32),
}

struct Step {
    width: usize,
    dest: Option<(usize, bool)>,
    write: Option<Write>,
    invoke: Option<(u32, Vec<usize>)>,
}

fn decode(u: &[u16], pc: usize) -> Option<Step> {
    let w = u[pc];
    let op = (w & 0xff) as u8;
    let a8 = usize::from(w >> 8);
    let a4 = usize::from((w >> 8) & 0xf);
    let at = |i: usize| u.get(pc + i).copied();
    let wide_result = matches!(op, 0x04..=0x06 | 0x0b | 0x16..=0x19 | 0x45 | 0x53 | 0x61 | 0x7d | 0x7e | 0x80 | 0x81 | 0x83 | 0x86 | 0x88 | 0x89 | 0x8b | 0x9b..=0xa5 | 0xab..=0xaf | 0xbb..=0xc5 | 0xcb..=0xcf);
    let mut step = Step {
        width: 1,
        dest: None,
        write: None,
        invoke: None,
    };
    match op {
        0x00 => {
            step.width = match w {
                0x0100 => 4 + 2 * usize::from(at(1)?),
                0x0200 => 2 + 4 * usize::from(at(1)?),
                0x0300 => {
                    let width = usize::from(at(1)?);
                    let size = usize::from(at(2)?) | usize::from(at(3)?) << 16;
                    4 + (width * size).div_ceil(2)
                }
                _ => 1,
            };
        }
        0x01 | 0x04 | 0x07 | 0x21 => step.dest = Some((a4, wide_result)),
        0x02 | 0x05 | 0x08 => {
            step.width = 2;
            step.dest = Some((a8, wide_result));
        }
        0x03 | 0x06 | 0x09 => {
            step.width = 3;
            step.dest = Some((usize::from(at(1)?), wide_result));
        }
        0x0a..=0x0d => step.dest = Some((a8, wide_result)),
        0x0e..=0x11 | 0x1d | 0x1e | 0x27 | 0x28 => {}
        0x12 => {
            let v = i32::from((w >> 12) as i16) << 28 >> 28;
            step.dest = Some((a4, false));
            step.write = Some(Write::Int(a4, v));
        }
        0x13 => {
            step.width = 2;
            step.dest = Some((a8, false));
            step.write = Some(Write::Int(a8, i32::from(at(1)? as i16)));
        }
        0x14 => {
            step.width = 3;
            step.dest = Some((a8, false));
            let v = u32::from(at(1)?) | u32::from(at(2)?) << 16;
            step.write = Some(Write::Int(a8, v as i32));
        }
        0x15 => {
            step.width = 2;
            step.dest = Some((a8, false));
            step.write = Some(Write::Int(a8, i32::from(at(1)?) << 16));
        }
        0x16 | 0x19 => {
            step.width = 2;
            step.dest = Some((a8, true));
        }
        0x17 => {
            step.width = 3;
            step.dest = Some((a8, true));
        }
        0x18 => {
            step.width = 5;
            step.dest = Some((a8, true));
        }
        0x1a => {
            step.width = 2;
            step.dest = Some((a8, false));
            step.write = Some(Write::Str(a8, u32::from(at(1)?)));
        }
        0x1b => {
            step.width = 3;
            step.dest = Some((a8, false));
            step.write = Some(Write::Str(a8, u32::from(at(1)?) | u32::from(at(2)?) << 16));
        }
        0x1c | 0x22 | 0xfe | 0xff => {
            step.width = 2;
            step.dest = Some((a8, false));
        }
        0x1f | 0x44..=0x4a | 0x2d..=0x31 | 0x60..=0x66 | 0x90..=0xaf | 0xd8..=0xe2 => {
            step.width = 2;
            if !matches!(op, 0x1f) {
                step.dest = Some((a8, wide_result));
            }
        }
        0x20 | 0x23 | 0x52..=0x58 | 0xd0..=0xd7 => {
            step.width = 2;
            step.dest = Some((a4, wide_result));
        }
        0x24 | 0x26 | 0x2a | 0x2b | 0x2c => step.width = 3,
        0x25 => step.width = 3,
        0x29 | 0x32..=0x3d | 0x4b..=0x51 | 0x59..=0x5f | 0x67..=0x6d => step.width = 2,
        0x6e..=0x72 | 0x74..=0x78 | 0xfc | 0xfd => {
            step.width = 3;
            let method = u32::from(at(1)?);
            let count = usize::from(w >> 12);
            let regs = at(2)?;
            if matches!(op, 0x6e..=0x72) {
                let list = [
                    usize::from(regs & 0xf),
                    usize::from((regs >> 4) & 0xf),
                    usize::from((regs >> 8) & 0xf),
                    usize::from((regs >> 12) & 0xf),
                    a4,
                ];
                step.invoke = Some((method, list[..count.min(5)].to_vec()));
            } else if matches!(op, 0x74..=0x78) {
                let first = usize::from(regs);
                step.invoke = Some((method, (first..first + a8).collect()));
            }
        }
        0x7b..=0x8f => step.dest = Some((a4, wide_result)),
        0xb0..=0xcf => step.dest = Some((a4, wide_result)),
        0xfa | 0xfb => step.width = 4,
        _ => {}
    }
    Some(step)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_package_hash_is_the_base_36_of_its_java_hash_without_sign() {
        assert_eq!(hash("dev.phonedriver.testbed"), "puuhs2");
        assert_eq!(hash("androidx.compose.material3"), "uh7d8r");
        assert_eq!(hash("androidx.compose.foundation.layout"), "2w3rfo");
    }

    #[test]
    fn the_packages_of_the_apps_own_classes_are_listed_and_the_libraries_are_not() {
        let dex = include_bytes!("../tests/fixtures/sight/agent.dex");
        let own = packages(dex, "dev.phonedriver");
        assert_eq!(
            own.iter().map(String::as_str).collect::<Vec<_>>(),
            ["dev.phonedriver.agent"]
        );
        assert!(packages(dex, "com.example").is_empty());
        assert!(packages(b"not a dex", "dev").is_empty());
        assert!(has(dex, "Ldev/phonedriver/agent/ComposeSight;"));
        assert!(!has(dex, "Ldev/phonedriver/agent/Nope;"));
    }

    #[test]
    fn the_keys_and_source_information_the_compose_compiler_wrote_are_read_from_the_code() {
        let dex = include_bytes!("../tests/fixtures/compose/calls.dex");
        let got = compose_infos(&[dex]);
        assert_eq!(
            got.get(&-565217106).map(String::as_str),
            Some("C(Screen)12@300L10,13@340L9:Screen.kt#abc12")
        );
        assert_eq!(
            got.get(&123456).map(String::as_str),
            Some("CC(remember):Screen.kt#abc12")
        );
        assert_eq!(got.get(&77).map(String::as_str), Some("*5@10L3"));
        assert_eq!(
            got.get(&88).map(String::as_str),
            Some("C(Other)9@1L1:Screen.kt#abc12")
        );
        assert_eq!(
            got.get(&99).map(String::as_str),
            Some("C(AfterWide)2@1L1:Screen.kt#abc12")
        );
        assert_eq!(
            got.get(&51907373).map(String::as_str),
            Some("C46@100L5,47@130L9:Screen.kt#abc12"),
            "a body's own string goes with the key of its trace event"
        );
        assert_eq!(
            got.len(),
            6,
            "a key that is not a constant is left out: {got:?}"
        );
        assert!(compose_infos(&[b"not a dex"]).is_empty());
        let agent = include_bytes!("../tests/fixtures/sight/agent.dex");
        assert!(compose_infos(&[agent]).is_empty());
    }
}
