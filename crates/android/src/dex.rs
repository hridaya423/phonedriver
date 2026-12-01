//! Which packages an app's own code lives in (decision D497): Compose names a file's package by a hash of its name,
//! so the packages of the classes in the app's dex files tell which hash is the app's.

use std::collections::BTreeSet;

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
}
