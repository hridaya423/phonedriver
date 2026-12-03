//! Source Sight for Jetpack Compose (decisions D864 to D868): the file and line of each composable call on screen in
//! a debug build. `launch --source` starts the app with a JVMTI agent that loads phonedriver's reader into the app's
//! process before its first composition; the reader sends each composition group's `sourceInformation` and box, and
//! this module turns them into the calls of the app's own code.

use std::collections::HashSet;
use std::io::Read as _;

use phonedriver_core::device::{AppId, Result};
use phonedriver_core::error::Error;
use phonedriver_core::geometry::Rect;
use phonedriver_core::sight::Made;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::adb::Adb;
use crate::device::package_name;

/// The abstract socket the reader listens on, followed by the app's process id.
const SOCKET: &str = "phonedriver_compose_";
/// The largest reply read. The testbed's busiest Compose screen gave 90 KB.
const REPLY_LIMIT: u64 = 16 << 20;
/// `WindowInspector`, which lists the app's windows to the reader, came in Android 10.
const MIN_API: u32 = 29;
const TMP: &str = "/data/local/tmp";
const AGENT: &str = "libphonedriver-compose.so";
const READER: &str = "phonedriver-compose.jar";

/// Packages whose calls are a library's, not the app's own code.
const LIBRARIES: [&str; 9] = [
    "androidx.",
    "android.",
    "kotlin.",
    "kotlinx.",
    "java.",
    "javax.",
    "com.google.android.",
    "com.google.accompanist.",
    "org.jetbrains.",
];

fn refused(detail: String) -> Error {
    Error::Refused { detail }
}

/// The hash the Compose compiler writes after a file's name: the package's Java `hashCode`, made positive, in base
/// 36 (`dev.phonedriver.testbed` is `puuhs2`).
pub(crate) fn package_hash(package: &str) -> String {
    let h = package
        .encode_utf16()
        .fold(0i32, |h, c| h.wrapping_mul(31).wrapping_add(i32::from(c)));
    let mut n = h.unsigned_abs();
    let mut digits = Vec::new();
    loop {
        digits.push(char::from_digit(n % 36, 36).unwrap_or('0'));
        n /= 36;
        if n == 0 {
            break;
        }
    }
    digits.iter().rev().collect()
}

/// Adds the packages of the classes one dex file names, from its type list.
pub(crate) fn dex_packages(dex: &[u8], into: &mut HashSet<String>) {
    let word = |at: usize| {
        dex.get(at..at + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    };
    let (Some(strings), Some(count), Some(types)) = (word(0x3C), word(0x40), word(0x44)) else {
        return;
    };
    for t in 0..count {
        let Some(at) = word(types + 4 * t).and_then(|s| word(strings + 4 * s)) else {
            return;
        };
        let mut p = at;
        while dex.get(p).is_some_and(|b| b & 0x80 != 0) {
            p += 1;
        }
        p += 1;
        let Some(rest) = dex.get(p..) else {
            continue;
        };
        let end = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
        let Ok(descriptor) = std::str::from_utf8(&rest[..end]) else {
            continue;
        };
        if let Some((package, _)) = descriptor
            .strip_prefix('L')
            .and_then(|d| d.strip_suffix(';'))
            .and_then(|class| class.rsplit_once('/'))
        {
            into.insert(package.replace('/', "."));
        }
    }
}

/// The hashes of the app's own packages: those of `packages` that are no library's.
pub(crate) fn own(packages: &HashSet<String>) -> HashSet<String> {
    packages
        .iter()
        .filter(|p| !LIBRARIES.iter().any(|l| p.starts_with(l)))
        .map(|p| package_hash(p))
        .collect()
}

/// One group's `sourceInformation`, as the Compose runtime's `parseSourceInformation` reads it.
#[derive(Debug, PartialEq)]
struct Info {
    call: bool,
    name: Option<String>,
    /// The 1-based line of each call the group makes, in call order, and whether it repeats (a call in a loop).
    lines: Vec<(Option<u32>, bool)>,
    file: Option<String>,
    hash: Option<String>,
}

fn info(s: &str) -> Option<Info> {
    let b = s.as_bytes();
    let mut i = 0;
    let (mut call, mut name) = (false, None);
    if b.first() == Some(&b'C') {
        call = true;
        i = 1;
        if b.get(i) == Some(&b'C') {
            i += 1;
        }
        if b.get(i) == Some(&b'(') {
            let close = i + s[i..].find(')')?;
            name = Some(s[i + 1..close].to_string()).filter(|n| !n.is_empty());
            i = close + 1;
        }
    }
    while i + 1 < b.len() && b[i].is_ascii_alphabetic() && b[i + 1] == b'(' {
        let mut depth = 0;
        i += 2;
        while depth > 0 || *b.get(i)? != b')' {
            match b[i] {
                b'(' => depth += 1,
                b')' => depth -= 1,
                _ => {}
            }
            i += 1;
        }
        i += 1;
    }
    let mut lines = Vec::new();
    if b.get(i) != Some(&b':') {
        while i < b.len() && b[i] != b':' {
            let repeats = b[i] == b'*';
            if repeats {
                i += 1;
            }
            let at = i + s[i..].find('@')?;
            let line = s[i..at].parse::<u32>().ok().map(|l| l + 1);
            i = at + 1 + s[at + 1..].find([',', ':']).unwrap_or(s.len() - at - 1);
            if b.get(i) == Some(&b',') {
                i += 1;
            }
            lines.push((line, repeats));
        }
    }
    let (file, hash) = s
        .get(i + 1..)
        .map(|rest| rest.split_once('#').unwrap_or((rest, "")))
        .unwrap_or_default();
    Some(Info {
        call,
        name,
        lines,
        file: Some(file.to_string()).filter(|f| !f.is_empty()),
        hash: Some(hash.to_string()).filter(|h| !h.is_empty()),
    })
}

impl Info {
    /// The line of the call at `index` among this group's calls; calls past the list repeat from the first
    /// repeating one, as `SourceInformationContext.sourceLocation` reads them.
    fn line_of(&self, index: usize) -> Option<u32> {
        let n = self.lines.len();
        let mut at = index;
        if at >= n
            && let Some(rep) = self.lines.iter().position(|l| l.1)
        {
            at = (index - rep) % (n - rep) + rep;
        }
        self.lines.get(at)?.0
    }
}

struct Group {
    info: Option<Info>,
    own_box: Option<[f32; 4]>,
    parent: Option<usize>,
}

/// The calls of the app's own code on screen, parents before children, from a reader's reply, with their boxes in
/// points. `own` holds the package hashes of the app's own code.
pub(crate) fn made(reply: &str, own: &HashSet<String>) -> std::result::Result<Vec<Made>, String> {
    let mut lines = reply.lines();
    let head = lines.next().unwrap_or_default();
    if let Some(why) = head.strip_prefix("E ") {
        return Err(why.to_string());
    }
    let density = head
        .strip_prefix("compose ")
        .and_then(|h| h.split(' ').find_map(|w| w.strip_prefix("density=")))
        .and_then(|d| d.parse::<f32>().ok())
        .filter(|d| *d > 0.0)
        .ok_or_else(|| format!("the reply did not start with its density: {head:.60}"))?;
    let mut groups: Vec<Group> = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    let (mut dx, mut dy) = (0.0, 0.0);
    for line in lines {
        if let Some(offset) = line.strip_prefix("V ") {
            let mut it = offset.split(' ').filter_map(|v| v.parse::<f32>().ok());
            (dx, dy) = (it.next().unwrap_or(0.0), it.next().unwrap_or(0.0));
            continue;
        }
        let mut fields = line.split('\t');
        let Some(depth) = fields.next().and_then(|d| d.parse::<usize>().ok()) else {
            continue;
        };
        let info = fields.next().filter(|s| !s.is_empty()).and_then(info);
        let own_box = fields.next().and_then(|b| {
            let v: Vec<f32> = b.split(',').filter_map(|x| x.parse().ok()).collect();
            (v.len() == 4).then(|| [v[0] + dx, v[1] + dy, v[2] + dx, v[3] + dy])
        });
        stack.truncate(depth);
        groups.push(Group {
            info,
            own_box,
            parent: stack.last().copied(),
        });
        stack.push(groups.len() - 1);
    }
    let n = groups.len();
    let mut boxes: Vec<Option<[f32; 4]>> = vec![None; n];
    let mut under: Vec<Option<[f32; 4]>> = vec![None; n];
    for i in (0..n).rev() {
        boxes[i] = groups[i].own_box.or(under[i]);
        if let (Some(b), Some(p)) = (boxes[i], groups[i].parent) {
            under[p] = Some(match under[p] {
                Some(u) => [
                    u[0].min(b[0]),
                    u[1].min(b[1]),
                    u[2].max(b[2]),
                    u[3].max(b[3]),
                ],
                None => b,
            });
        }
    }
    let mut calls_seen = vec![0usize; n];
    let mut made: Vec<Made> = Vec::new();
    let mut made_at: Vec<Option<usize>> = vec![None; n];
    for i in 0..n {
        let Some(p) = groups[i].parent else {
            continue;
        };
        if !groups[i].info.as_ref().is_some_and(|f| f.call) {
            continue;
        }
        let index = calls_seen[p];
        calls_seen[p] += 1;
        let Some(caller) = &groups[p].info else {
            continue;
        };
        let mut place = Some(p);
        let (file, hash) = loop {
            let Some(at) = place else {
                break (None, None);
            };
            if let Some(f) = groups[at].info.as_ref().filter(|f| f.file.is_some()) {
                break (f.file.as_deref(), f.hash.as_deref());
            }
            place = groups[at].parent;
        };
        let (Some(line), Some(file), Some(name), Some(b)) = (
            caller.line_of(index),
            file,
            groups[i].info.as_ref().and_then(|f| f.name.as_deref()),
            boxes[i],
        ) else {
            continue;
        };
        if !hash.is_some_and(|h| own.contains(h)) || b[2] <= b[0] || b[3] <= b[1] {
            continue;
        }
        let mut up = groups[i].parent;
        let parent = loop {
            match up {
                Some(a) if made_at[a].is_some() => break made_at[a],
                Some(a) => up = groups[a].parent,
                None => break None,
            }
        };
        made_at[i] = Some(made.len());
        made.push(Made {
            widget: name.to_string(),
            file: file.to_string(),
            line,
            parent,
            bounds: Some(Rect {
                x: b[0] / density,
                y: b[1] / density,
                w: (b[2] - b[0]) / density,
                h: (b[3] - b[1]) / density,
            }),
            boxed: true,
            ..Made::default()
        });
    }
    Ok(made)
}

/// What the reader in `app` sends now, or `None` when no reader runs there (the app was not started with
/// `launch --source`, or it was started again since).
pub(crate) async fn read(adb: &Adb, serial: &str, app: &str) -> Result<Option<String>> {
    let pids = adb
        .shell(serial, &format!("pidof {app}"))
        .await?
        .stdout_text();
    let Some(pid) = pids.split_whitespace().next() else {
        return Ok(None);
    };
    let Ok(mut s) = adb.open_abstract(serial, &format!("{SOCKET}{pid}")).await else {
        return Ok(None);
    };
    let lost =
        |e: std::io::Error| refused(format!("{app}'s Compose reader stopped answering: {e}"));
    if s.write_all(b"tree\n").await.is_err() {
        return Ok(None);
    }
    let mut reply = Vec::new();
    (&mut s)
        .take(REPLY_LIMIT)
        .read_to_end(&mut reply)
        .await
        .map_err(lost)?;
    Ok((!reply.is_empty()).then(|| String::from_utf8_lossy(&reply).into_owned()))
}

/// The native agent for `abi`, from the agent jar.
fn agent_for(jar: &[u8], abi: &str) -> Option<Vec<u8>> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(jar)).ok()?;
    let mut entry = zip.by_name(&format!("jvmti/{abi}/{AGENT}")).ok()?;
    let mut bytes = Vec::new();
    entry.read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

/// Whether the agent jar carries native agents: `android-agent/build.sh` leaves them out when it finds no NDK
/// (decision D871).
fn has_reader(jar: &[u8]) -> bool {
    zip::ZipArchive::new(std::io::Cursor::new(jar)).is_ok_and(|zip| {
        zip.file_names()
            .any(|n| n.is_ok_and(|n| n.starts_with("jvmti/")))
    })
}

/// The agent for the device and the launcher activity to start, from the jar and what the device said to one shell
/// call: its API level, its processor, `run-as <app> id`, and the resolved launcher activity. Each refusal says why.
fn checked(jar: &[u8], name: &str, probe: &str) -> Result<(Vec<u8>, String)> {
    if !has_reader(jar) {
        return Err(refused(
            "this build of phonedriver has no Compose reader (built without the Android NDK)"
                .into(),
        ));
    }
    let mut said = probe.lines().map(str::trim);
    let api: u32 = said.next().and_then(|l| l.parse().ok()).unwrap_or(0);
    let abi = said.next().unwrap_or_default().to_string();
    let rest: Vec<&str> = said.collect();
    if api < MIN_API {
        return Err(refused(format!(
            "Compose source lines need Android 10 (API {MIN_API}) or later, where phonedriver can load its reader into an app; this device runs API {api}"
        )));
    }
    if !rest.iter().any(|l| l.starts_with("uid=")) {
        let why = rest
            .iter()
            .find(|l| l.starts_with("run-as:"))
            .copied()
            .unwrap_or("run-as refused it");
        return Err(refused(format!(
            "{name} is not a debuggable build ({why}), so phonedriver does not load its reader into it; a debug build (`./gradlew installDebug`) gives Compose lines"
        )));
    }
    let component = rest
        .iter()
        .rev()
        .find(|l| l.starts_with(&format!("{name}/")))
        .ok_or_else(|| {
            refused(format!(
                "{name} has no launcher activity to start it with its Compose reader"
            ))
        })?
        .to_string();
    let agent = agent_for(jar, &abi).ok_or_else(|| {
        refused(format!(
            "phonedriver has no Compose reader for this device's processor ({abi}); it has them for arm64-v8a, armeabi-v7a, x86_64 and x86"
        ))
    })?;
    Ok((agent, component))
}

/// Stops `app` and starts it again with the reader loaded before its first composition (decision D865). Refused for
/// an app that is not debuggable, below Android 10, and on an ABI phonedriver has no agent for.
pub(crate) async fn launch(adb: &Adb, serial: &str, app: &AppId) -> Result<()> {
    package_name(app)?;
    let name = &app.0;
    let probe = adb
        .shell(
            serial,
            &format!(
                "getprop ro.build.version.sdk; getprop ro.product.cpu.abi; run-as {name} id 2>&1; cmd package resolve-activity --brief -a android.intent.action.MAIN -c android.intent.category.LAUNCHER {name}"
            ),
        )
        .await?
        .stdout_text();
    let (agent, component) = checked(crate::agent::JAR, name, &probe)?;
    adb.push(serial, &agent, &format!("{TMP}/{AGENT}"), 0o644)
        .await?;
    adb.push(serial, crate::agent::JAR, &format!("{TMP}/{READER}"), 0o644)
        .await?;
    let copied = adb
        .shell(
            serial,
            &format!(
                "run-as {name} sh -c 'mkdir -p code_cache && rm -f code_cache/{AGENT} code_cache/{READER} && cp {TMP}/{AGENT} {TMP}/{READER} code_cache/ && chmod 444 code_cache/{READER} && echo copied' 2>&1; rm -f {TMP}/{AGENT} {TMP}/{READER}"
            ),
        )
        .await?
        .stdout_text();
    if !copied.contains("copied") {
        return Err(refused(format!(
            "the Compose reader could not be put in {name}'s own folder: {}",
            copied.trim()
        )));
    }
    let cache = format!("/data/data/{name}/code_cache");
    let started = adb
        .shell(
            serial,
            &format!(
                "am start -S -W -n {component} --attach-agent {cache}/{AGENT}={cache}/{READER} 2>&1"
            ),
        )
        .await?
        .stdout_text();
    if started.contains("Status: ok") {
        Ok(())
    } else {
        Err(refused(format!(
            "{name} did not start with its Compose reader: {}",
            started.trim()
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use phonedriver_core::element::{Actions, Element, ElementState, Ref, Role, Source};
    use phonedriver_core::sight::Sight;

    fn testbed() -> HashSet<String> {
        own(&["dev.phonedriver.testbed".to_string()].into())
    }

    fn sight(fixture: &str) -> Sight {
        Sight {
            framework: "Compose".into(),
            root: String::new(),
            made: made(fixture, &testbed()).unwrap(),
            note: None,
        }
    }

    fn at(s: &Sight, px: [f32; 4]) -> String {
        const DENSITY: f32 = 2.625;
        let e = Element {
            r#ref: Ref(1),
            role: Role::Button,
            label: None,
            value: None,
            hint: None,
            id: None,
            bounds: Rect {
                x: px[0] / DENSITY,
                y: px[1] / DENSITY,
                w: (px[2] - px[0]) / DENSITY,
                h: (px[3] - px[1]) / DENSITY,
            },
            state: ElementState::empty(),
            actions: Actions::empty(),
            position: None,
            collection: None,
            source: Source::Tree,
            children: Vec::new(),
        };
        s.spot(&e, None)
            .map(|spot| spot.line())
            .unwrap_or_else(|u| format!("{u:?}"))
    }

    #[test]
    fn the_package_hash_is_the_one_the_compose_compiler_writes() {
        assert_eq!(package_hash("dev.phonedriver.testbed"), "puuhs2");
        assert_eq!(package_hash("androidx.compose.material3"), "uh7d8r");
        assert_eq!(package_hash("androidx.compose.runtime"), "9igjgp");
    }

    #[test]
    fn source_information_gives_each_call_its_line() {
        let button = info("C(Button)P(1)65@2818L233,69@3068L743:ComposeScreen.kt#puuhs2").unwrap();
        assert_eq!(
            button,
            Info {
                call: true,
                name: Some("Button".into()),
                lines: vec![(Some(66), false), (Some(70), false)],
                file: Some("ComposeScreen.kt".into()),
                hash: Some("puuhs2".into()),
            }
        );
        let item = info("CN(n)*99@4518L125,97@4396L274:ComposeScreen.kt#puuhs2").unwrap();
        assert_eq!((item.call, item.name.as_deref()), (true, None));
        assert_eq!(item.line_of(1), Some(98));
        assert_eq!(
            item.line_of(2),
            Some(100),
            "past the list, calls repeat from the first repeating one"
        );
        let remember = info("CC(remember):ComposeScreen.kt#9igjgp").unwrap();
        assert_eq!(remember.name.as_deref(), Some("remember"));
        assert!(remember.lines.is_empty());
        let plain = info("94@3678L205").unwrap();
        assert!(!plain.call && plain.file.is_none());
        assert_eq!(plain.line_of(0), Some(95));
    }

    /// Element boxes are the accessibility tree's on the API 37 emulator, read with the two dumps
    /// (docs/spikes/compose-source.md); each line is checked against testbeds/android's `ComposeScreen.kt`.
    #[test]
    fn each_element_of_two_compose_screens_is_placed_at_its_own_call() {
        let compose = sight(include_str!("../tests/fixtures/compose/compose.txt"));
        let found = [
            ([0., 268., 225., 311.], "ComposeScreen.kt:65  Text"),
            ([0., 312., 396., 437.], "ComposeScreen.kt:66  Button"),
            ([0., 437., 137., 563.], "ComposeScreen.kt:73  Switch"),
            ([137., 437., 274., 543.], "ComposeScreen.kt:73  Switch"),
            ([274., 437., 411., 543.], "ComposeScreen.kt:73  Switch"),
            (
                [21., 543., 1059., 648.],
                "ComposeScreen.kt:86  BasicTextField",
            ),
            ([0., 648., 1080., 2361.], "ComposeScreen.kt:96  LazyColumn"),
            ([32., 639., 1048., 746.], "ComposeScreen.kt:98  Text"),
            ([32., 1602., 1048., 1709.], "ComposeScreen.kt:98  Text"),
        ];
        for (px, line) in found {
            assert_eq!(at(&compose, px), line, "{px:?}");
        }
        assert_eq!(
            at(&compose, [0., 142., 231., 268.]),
            "NotMade",
            "a layout button above the Compose view is no call's"
        );
        let later = sight(include_str!("../tests/fixtures/compose/treecompose.txt"));
        assert_eq!(
            at(&later, [0., 269., 365., 395.]),
            "ComposeScreen.kt:127  Button"
        );
        assert_eq!(
            at(&later, [0., 394., 204., 437.]),
            "ComposeScreen.kt:128  Text"
        );
    }

    #[test]
    fn a_library_call_is_never_the_app_s_and_a_reader_error_is_said() {
        let calls = made(
            include_str!("../tests/fixtures/compose/compose.txt"),
            &testbed(),
        )
        .unwrap();
        assert!(
            calls.iter().all(|m| m.file == "ComposeScreen.kt"),
            "{calls:#?}"
        );
        assert!(calls.iter().all(|m| m.boxed && m.bounds.is_some()));
        let none = made(
            include_str!("../tests/fixtures/compose/compose.txt"),
            &HashSet::new(),
        )
        .unwrap();
        assert!(none.is_empty());
        assert_eq!(made("E timeout", &testbed()), Err("timeout".to_string()));
        assert!(made("hello", &testbed()).unwrap_err().contains("density"));
    }

    #[test]
    fn a_dex_names_its_classes_packages_and_the_app_s_own_are_those_of_no_library() {
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(crate::agent::JAR)).unwrap();
        let mut dex = Vec::new();
        zip.by_name("classes.dex")
            .unwrap()
            .read_to_end(&mut dex)
            .unwrap();
        let mut packages = HashSet::new();
        dex_packages(&dex, &mut packages);
        assert!(packages.contains("dev.phonedriver.agent"), "{packages:?}");
        assert!(packages.contains("android.view"), "{packages:?}");
        let mine = own(&packages);
        assert!(mine.contains(&package_hash("dev.phonedriver.agent")));
        assert!(!mine.contains(&package_hash("android.view")));
        assert!(!mine.contains(&package_hash("java.lang")));
    }

    #[test]
    fn the_agent_jar_holds_a_native_agent_for_each_processor_or_none_when_built_without_the_ndk() {
        let jar = crate::agent::JAR;
        for abi in ["arm64-v8a", "armeabi-v7a", "x86_64", "x86"] {
            match agent_for(jar, abi) {
                Some(so) => assert_eq!(&so[..4], b"\x7fELF", "{abi}"),
                None => assert!(!has_reader(jar), "{abi} alone is missing"),
            }
        }
        assert!(agent_for(jar, "riscv64").is_none());
    }

    fn jar(with_reader: bool) -> Vec<u8> {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("classes.dex", options).unwrap();
        zip.write_all(b"dex").unwrap();
        if with_reader {
            zip.start_file(format!("jvmti/x86_64/{AGENT}"), options)
                .unwrap();
            zip.write_all(b"\x7fELF").unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn probe(api: u32, run_as: &str) -> String {
        format!("{api}\nx86_64\n{run_as}\npriority=0 preferredOrder=0\ndev.x/.MainActivity\n")
    }

    #[test]
    fn android_9_and_older_are_refused_with_the_version_needed() {
        const DEBUGGABLE: &str = "uid=10123(u0_a123) gid=10123(u0_a123)";
        for api in [26, 27, 28] {
            let e = checked(&jar(true), "dev.x", &probe(api, DEBUGGABLE)).unwrap_err();
            assert_eq!(
                e.to_string(),
                format!(
                    "Compose source lines need Android 10 (API 29) or later, where phonedriver can load its reader into an app; this device runs API {api}"
                )
            );
        }
        let (agent, component) = checked(&jar(true), "dev.x", &probe(29, DEBUGGABLE)).unwrap();
        assert_eq!(
            (&agent[..], component.as_str()),
            (&b"\x7fELF"[..], "dev.x/.MainActivity")
        );
        let e = checked(
            &jar(true),
            "dev.x",
            &probe(37, "run-as: package not debuggable: dev.x"),
        )
        .unwrap_err()
        .to_string();
        assert!(
            e.contains("dev.x is not a debuggable build (run-as: package not debuggable: dev.x)"),
            "{e}"
        );
    }

    #[test]
    fn a_jar_built_without_the_ndk_says_so_before_anything_else() {
        let e = checked(&jar(false), "dev.x", &probe(26, "")).unwrap_err();
        assert_eq!(
            e.to_string(),
            "this build of phonedriver has no Compose reader (built without the Android NDK)"
        );
    }
}
