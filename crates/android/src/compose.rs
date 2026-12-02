//! Source Sight for Jetpack Compose (decision D497): the line of the app's code that made each semantics node on
//! screen. The slot table that holds it lives in the app's process, so a class the agent jar carries
//! (`ComposeSight`) is loaded there through the app's debugger, run once on the main thread, and answers with a JSON
//! string. The app is held for that one call only, and it is free again whenever the connection ends.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use phonedriver_core::device::Result;
use phonedriver_core::error::Error;
use phonedriver_core::geometry::Rect;
use phonedriver_core::sight::Made;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;

use crate::adb::Adb;
use crate::jdwp::{Arg, Jdwp};

const COMPOSE_VIEW: &str = "Landroidx/compose/ui/platform/AndroidComposeView;";
const ACTIVITY_THREAD: &str = "Landroid/app/ActivityThread;";
const STOP_LIMIT: Duration = Duration::from_secs(4);
const ATTACH_LIMIT: Duration = Duration::from_secs(3);
const HOLD_LIMIT: Duration = Duration::from_secs(8);
const DETACH_LIMIT: Duration = Duration::from_secs(2);

/// What one read of an app's Compose screens gave.
#[derive(Debug)]
pub struct Read {
    pub made: Vec<Made>,
    pub held: Duration,
}

fn refused(detail: String) -> Error {
    Error::Refused { detail }
}

/// What a group's source information says: the name of the call it is, and the line of each of the calls inside it.
#[derive(Debug, Default, Clone)]
struct Info {
    call: bool,
    name: Option<String>,
    file: Option<String>,
    hash: Option<String>,
    lines: Vec<i64>,
    repeat: Option<usize>,
}

fn balanced(s: &str, open: usize) -> Option<usize> {
    let mut depth = 0;
    for (i, c) in s[open..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(open + i);
                }
            }
            _ => {}
        }
    }
    None
}

/// `C(Button)P(1,2)131@4571L12,*140@5000L9:ComposeScreen.kt#puuhs2`. A line is the number written plus one.
fn parse_info(s: &str) -> Info {
    let mut info = Info::default();
    let mut i = 0;
    if s.starts_with('C') {
        info.call = true;
        i = if s.starts_with("CC") { 2 } else { 1 };
        if s[i..].starts_with('(')
            && let Some(close) = balanced(s, i)
        {
            info.name = Some(s[i + 1..close].to_string());
            i = close + 1;
        }
    }
    while let Some(letter) = s[i..].chars().next().filter(char::is_ascii_alphabetic)
        && s[i + 1..].starts_with('(')
    {
        let _ = letter;
        match balanced(s, i + 1) {
            Some(close) => i = close + 1,
            None => break,
        }
    }
    let colon = s[i..].find(':').map_or(s.len(), |c| i + c);
    for loc in s[i..colon].split(',').filter(|l| !l.is_empty()) {
        let repeated = loc.starts_with('*');
        if repeated && info.repeat.is_none() {
            info.repeat = Some(info.lines.len());
        }
        let loc = loc.trim_start_matches('*');
        info.lines.push(
            loc.split_once('@')
                .filter(|(n, _)| !n.is_empty())
                .and_then(|(n, _)| n.parse::<i64>().ok())
                .map_or(-1, |n| n + 1),
        );
    }
    if colon < s.len() {
        let rest = &s[colon + 1..];
        let (file, hash) = rest
            .split_once('#')
            .map_or((rest, None), |(f, h)| (f, Some(h)));
        info.file = Some(file.to_string()).filter(|f| !f.is_empty());
        info.hash = hash.map(str::to_string);
    }
    info
}

#[derive(Default, Clone)]
struct Place {
    line: i64,
    file: Option<String>,
    hash: Option<String>,
    name: Option<String>,
}

const CHAIN: usize = 40;

/// The compose nodes, as entries that name an element by where it is on screen; a node with no line of the app's
/// own keeps its place with no file, so that nothing else claims the element. `json` is the app's answer: the
/// groups of the slot table (depth, key) and which group made each semantics node; `infos` is what the app's dex files
/// say about each key; `hashes` are the package hashes of the app's own code, comma separated.
pub fn made(
    json: &str,
    density: f32,
    infos: &HashMap<i32, String>,
    hashes: &str,
) -> Result<Vec<Made>> {
    let v: Value = serde_json::from_str(json)
        .map_err(|_| refused("Compose's answer from the app was not readable".into()))?;
    if let Some(e) = v["error"].as_str() {
        if e.contains("the view has no composition") {
            return Ok(Vec::new());
        }
        return Err(refused(format!(
            "Compose's slot table could not be read ({e}); phonedriver read Compose 1.9 (BOM 2025.10)"
        )));
    }
    let groups: Vec<(usize, Option<i32>)> = v["groups"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|g| {
            (
                g[0].as_u64().unwrap_or(0) as usize,
                g[1].as_i64().and_then(|k| i32::try_from(k).ok()),
            )
        })
        .collect();
    let places = resolve(&groups, infos);
    let mine: Vec<&str> = hashes.split(',').filter(|h| !h.is_empty()).collect();
    let px = |b: &Value, i: usize| b[i].as_f64().unwrap_or(0.0) as f32 / density;
    Ok(v["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|n| {
            let place = n["g"].as_u64().and_then(|g| {
                let mut at = usize::try_from(g).ok()?;
                (0..CHAIN).find_map(|_| {
                    let (here, above) = places.get(at)?;
                    let hit = here.as_ref().filter(|p| {
                        p.line > 0
                            && p.file.is_some()
                            && (mine.is_empty()
                                || p.hash.as_deref().is_some_and(|h| mine.contains(&h)))
                    });
                    if hit.is_some() {
                        return hit.cloned();
                    }
                    at = (*above)?;
                    None
                })
            });
            let b = &n["b"];
            Made {
                widget: place
                    .as_ref()
                    .and_then(|p| p.name.clone())
                    .unwrap_or_default(),
                file: place
                    .as_ref()
                    .and_then(|p| p.file.clone())
                    .unwrap_or_default(),
                line: place
                    .as_ref()
                    .and_then(|p| u32::try_from(p.line).ok())
                    .unwrap_or(0),
                identifier: n["tag"].as_str().map(str::to_string),
                bounds: Some(Rect {
                    x: px(b, 0),
                    y: px(b, 1),
                    w: px(b, 2) - px(b, 0),
                    h: px(b, 3) - px(b, 1),
                }),
                exact: true,
                ..Made::default()
            }
        })
        .collect())
}

/// For each group, where the call that made it is (from the source information of its parent, at the number of
/// calls before it) and the group above it. A group whose key no string is written for is no call: the compiler
/// writes a string for every group that holds one.
fn resolve(
    groups: &[(usize, Option<i32>)],
    infos: &HashMap<i32, String>,
) -> Vec<(Option<Place>, Option<usize>)> {
    let mut parsed: HashMap<i32, Info> = HashMap::new();
    let info_of = |i: usize, parsed: &mut HashMap<i32, Info>| -> Option<Info> {
        let key = groups[i].1?;
        if let std::collections::hash_map::Entry::Vacant(slot) = parsed.entry(key) {
            slot.insert(parse_info(infos.get(&key)?));
        }
        parsed.get(&key).cloned()
    };
    let mut parent: Vec<Option<usize>> = Vec::with_capacity(groups.len());
    let mut stack: Vec<usize> = Vec::new();
    for (i, (depth, _)) in groups.iter().enumerate() {
        stack.truncate(*depth);
        parent.push(stack.last().copied());
        stack.push(i);
    }
    let mut calls = vec![0usize; groups.len()];
    let mut own: Vec<Option<Info>> = Vec::with_capacity(groups.len());
    let mut out: Vec<(Option<Place>, Option<usize>)> = Vec::with_capacity(groups.len());
    for i in 0..groups.len() {
        let info = info_of(i, &mut parsed);
        let mut place = Place {
            line: -1,
            name: info.as_ref().and_then(|n| n.name.clone()),
            ..Place::default()
        };
        if let Some(p) = parent[i] {
            if let Some(pi) = own[p].as_ref() {
                let lines = &pi.lines;
                let mut at = calls[p];
                if at >= lines.len()
                    && let Some(repeat) = pi.repeat.filter(|&r| r < lines.len())
                {
                    at = (calls[p] - repeat) % (lines.len() - repeat) + repeat;
                }
                if at < lines.len() {
                    place.line = lines[at];
                    let mut holder = Some(p);
                    while let Some(h) = holder
                        && own[h].as_ref().is_none_or(|n| n.file.is_none())
                    {
                        holder = parent[h];
                    }
                    if let Some(h) = holder.and_then(|h| own[h].as_ref()) {
                        place.file = h.file.clone();
                        place.hash = h.hash.clone();
                    }
                }
            }
            if info.as_ref().is_some_and(|n| n.call) {
                calls[p] += 1;
            }
        }
        own.push(info);
        out.push((Some(place), parent[i]));
    }
    out
}

/// Reads the source lines of the Compose nodes `app` shows, or nothing when it has no Compose on screen. `hashes`
/// are the package hashes of the app's own code, joined by commas.
pub async fn read(
    adb: &Adb,
    serial: &str,
    app: &str,
    density: f32,
    hashes: &str,
    infos: &HashMap<i32, String>,
) -> Result<Option<Read>> {
    let pids = adb
        .shell(serial, &format!("pidof {app}"))
        .await?
        .stdout_text();
    let pid: u32 = pids
        .split_whitespace()
        .next()
        .and_then(|p| p.parse().ok())
        .ok_or_else(|| refused(format!("{app} is not running")))?;
    let flags = adb
        .shell(
            serial,
            &format!("dumpsys package {app} | grep -m1 -E '^ +(pkgFlags|flags)=\\['"),
        )
        .await?
        .stdout_text();
    if !flags.contains("DEBUGGABLE") {
        return Err(refused(format!(
            "{app} is not a debuggable build, so its Compose lines cannot be read"
        )));
    }
    let attached = || {
        refused(format!(
            "a debugger is already attached to {app} (Android Studio?), so phonedriver does not attach to read its Compose lines"
        ))
    };
    let stream = adb.open_jdwp(serial, pid).await.map_err(|_| attached())?;
    let mut j = match tokio::time::timeout(ATTACH_LIMIT, Jdwp::connect(stream)).await {
        Ok(Ok(j)) => j,
        _ => return Err(attached()),
    };
    let out = session(&mut j, adb, serial, app, density, hashes, infos).await;
    let _ = tokio::time::timeout(DETACH_LIMIT, j.dispose()).await;
    out
}

async fn session(
    j: &mut Jdwp<TcpStream>,
    adb: &Adb,
    serial: &str,
    app: &str,
    density: f32,
    hashes: &str,
    infos: &HashMap<i32, String>,
) -> Result<Option<Read>> {
    let Some(view_class) = j.class(COMPOSE_VIEW).await? else {
        return Ok(None);
    };
    let thread_class = j
        .class(ACTIVITY_THREAD)
        .await?
        .ok_or_else(|| refused("the app has no ActivityThread".into()))?;
    let handler = j.method(thread_class, "handleDumpActivity", None).await?;
    let request = j.break_at(thread_class, handler).await?;
    let trigger = {
        let (adb, serial, command) = (
            adb.clone(),
            serial.to_string(),
            format!("dumpsys activity {app}"),
        );
        tokio::spawn(async move { adb.shell(&serial, &command).await })
    };
    let thread = match tokio::time::timeout(STOP_LIMIT, j.stopped(request)).await {
        Ok(Ok(thread)) => thread,
        Ok(Err(e)) => return Err(e),
        Err(_) => {
            let _ = j.clear_break(request).await;
            trigger.abort();
            return Err(refused(format!(
                "{app}'s main thread did not stop within {} s",
                STOP_LIMIT.as_secs()
            )));
        }
    };
    let began = Instant::now();
    let answers = match tokio::time::timeout(HOLD_LIMIT, run(j, thread, view_class)).await {
        Ok(answers) => answers,
        Err(_) => {
            let (set, cmd) = j.last_command();
            Err(refused(format!(
                "reading {app}'s Compose took more than {} s (waiting on debugger command {set}/{cmd}), so phonedriver let go of its main thread",
                HOLD_LIMIT.as_secs()
            )))
        }
    };
    let _ = j.clear_break(request).await;
    let _ = j.resume(thread).await;
    let held = began.elapsed();
    trigger.abort();
    let mut made_all = Vec::new();
    for json in answers? {
        made_all.extend(made(&json, density, infos, hashes)?);
    }
    Ok(Some(Read {
        made: made_all,
        held,
    }))
}

async fn run<S: AsyncRead + AsyncWrite + Unpin>(
    j: &mut Jdwp<S>,
    thread: u64,
    view_class: u64,
) -> Result<Vec<String>> {
    let views = j.instances(view_class).await?;
    if views.is_empty() {
        return Ok(Vec::new());
    }
    let missing = |what: &str| refused(format!("the app's runtime has no {what}"));
    let loader = j.class_loader(view_class).await?;
    let array = j.class("[B").await?.ok_or_else(|| missing("byte arrays"))?;
    let dex = j.bytes(array, &crate::agent::dex()?).await?;
    let buffer_class = j
        .class("Ljava/nio/ByteBuffer;")
        .await?
        .ok_or_else(|| missing("ByteBuffer"))?;
    let wrap = j
        .method(buffer_class, "wrap", Some("([B)Ljava/nio/ByteBuffer;"))
        .await?;
    let buffer = j
        .invoke_static(buffer_class, thread, wrap, &[Arg::Object(dex)])
        .await?;
    let memory = j
        .class("Ldalvik/system/InMemoryDexClassLoader;")
        .await?
        .ok_or_else(|| missing("InMemoryDexClassLoader"))?;
    let ctor = j
        .method(
            memory,
            "<init>",
            Some("(Ljava/nio/ByteBuffer;Ljava/lang/ClassLoader;)V"),
        )
        .await?;
    let ours = j
        .new_instance(
            memory,
            thread,
            ctor,
            &[Arg::Object(buffer.value), Arg::Object(loader)],
        )
        .await?;
    let loader_class = j
        .class("Ljava/lang/ClassLoader;")
        .await?
        .ok_or_else(|| missing("ClassLoader"))?;
    let load = j
        .method(
            loader_class,
            "loadClass",
            Some("(Ljava/lang/String;)Ljava/lang/Class;"),
        )
        .await?;
    let name = j.string("dev.phonedriver.agent.ComposeSight").await?;
    let class_object = j
        .invoke(ours, thread, loader_class, load, &[Arg::Str(name)])
        .await?;
    let sight = j.reflected(class_object.value).await?;
    let read = j
        .method(
            sight,
            "read",
            Some("(Ljava/lang/Object;)Ljava/lang/String;"),
        )
        .await?;
    let mut out = Vec::new();
    for view in views {
        let answer = j
            .invoke_static(sight, thread, read, &[Arg::Object(view)])
            .await?;
        out.push(j.string_value(answer.value).await?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn infos() -> HashMap<i32, String> {
        [
            (
                1,
                "C(Screen)10@100L5,12@150L9,*20@300L4,*21@350L4:Screen.kt#mine1",
            ),
            (2, "C(Button)P(1)3@1L1:Button.kt#lib01"),
            (3, "CC(Text)5@2L2:Text.kt#lib01"),
            (4, "*7@10L3"),
            (5, "C(Card)8@1L1:Card.kt#lib01"),
        ]
        .into_iter()
        .map(|(k, v)| (k, v.to_string()))
        .collect()
    }

    #[test]
    fn source_information_gives_each_call_its_line_and_the_nearest_file_above_it() {
        let i = parse_info("C(Screen)P(1,2)N(a)10@100L5,*20@300L4:Screen.kt#mine1");
        assert!(i.call);
        assert_eq!(i.name.as_deref(), Some("Screen"));
        assert_eq!(i.lines, vec![11, 21]);
        assert_eq!(i.repeat, Some(1));
        assert_eq!(i.file.as_deref(), Some("Screen.kt"));
        assert_eq!(i.hash.as_deref(), Some("mine1"));
        let r = parse_info("*7@10L3");
        assert!(!r.call && r.file.is_none());
        assert_eq!((r.lines, r.repeat), (vec![8], Some(0)));
        assert!(parse_info("CC(remember):Screen.kt#abc").lines.is_empty());
    }

    #[test]
    fn a_node_gets_the_line_of_the_apps_own_call_that_made_it_and_never_a_librarys() {
        let json = r#"{"groups":[
            [0,100,1],
            [1,1,1],
            [2,2,1],
            [3,3,1],
            [2,5,0],
            [2,2,1],
            [3,4,0]],
          "nodes":[
            {"b":[0,100,1080,244],"tag":"go","g":3},
            {"b":[0,300,1080,400],"g":4},
            {"b":[0,500,1080,600],"g":5},
            {"b":[0,700,1080,800]}]}"#;
        let made = made(json, 2.0, &infos(), "mine1").unwrap();
        assert_eq!(made.len(), 4, "{made:#?}");
        assert!(made[3].file.is_empty() && made[3].line == 0 && made[3].bounds.is_some());
        assert_eq!(made[0].widget, "Button");
        assert_eq!(made[0].file, "Screen.kt");
        assert_eq!(made[0].line, 11);
        assert_eq!(made[0].identifier.as_deref(), Some("go"));
        assert_eq!((made[1].widget.as_str(), made[1].line), ("Card", 13));
        assert_eq!((made[2].widget.as_str(), made[2].line), ("Button", 21));
        assert_eq!(
            made[0].bounds,
            Some(Rect {
                x: 0.0,
                y: 50.0,
                w: 540.0,
                h: 72.0
            })
        );
        assert!(made.iter().all(|m| m.exact));
        let other = super::made(json, 2.0, &infos(), "other").unwrap();
        assert!(
            other.iter().all(|m| m.file.is_empty() && m.line == 0),
            "a hash that is not the app's: {other:#?}"
        );
    }

    #[test]
    fn calls_past_the_written_ones_start_the_repeated_ones_again() {
        let mut groups = vec![r#"[0,1,1]"#.to_string()];
        let mut nodes = Vec::new();
        for k in 0..5 {
            groups.push("[1,2,1]".to_string());
            nodes.push(format!(r#"{{"b":[0,{k},10,{k}],"g":{}}}"#, k + 1));
        }
        let json = format!(
            r#"{{"groups":[{}],"nodes":[{}]}}"#,
            groups.join(","),
            nodes.join(",")
        );
        let lines: Vec<u32> = made(&json, 1.0, &infos(), "mine1")
            .unwrap()
            .iter()
            .map(|m| m.line)
            .collect();
        assert_eq!(lines, vec![11, 13, 21, 22, 21]);
    }

    #[test]
    fn a_group_with_no_string_is_not_a_call_and_is_not_counted() {
        let json = r#"{"groups":[[0,1,1],[1,999,0],[1,2,1]],"nodes":[{"b":[0,0,10,10],"g":2}]}"#;
        let made = made(json, 1.0, &infos(), "mine1").unwrap();
        assert_eq!(made.len(), 1);
        assert_eq!(made[0].line, 11, "{made:#?}");
    }

    #[test]
    fn an_error_from_the_app_is_a_refusal_that_names_the_compose_version_read() {
        let e = made(
            r#"{"error":"java.lang.NoSuchMethodException: getX"}"#,
            2.0,
            &HashMap::new(),
            "",
        )
        .unwrap_err()
        .to_string();
        assert!(
            e.contains("NoSuchMethodException") && e.contains("BOM 2025.10"),
            "{e}"
        );
        assert!(made("nope", 2.0, &HashMap::new(), "").is_err());
        let none = made(
            r#"{"error":"java.lang.IllegalStateException: the view has no composition"}"#,
            2.0,
            &HashMap::new(),
            "",
        );
        assert!(none.unwrap().is_empty());
    }

    #[tokio::test]
    #[ignore = "needs an emulator: PHONEDRIVER_LIVE_SERIAL, with a debuggable Compose app in front"]
    async fn live_the_main_thread_is_held_for_a_short_read() {
        let serial = std::env::var("PHONEDRIVER_LIVE_SERIAL").unwrap();
        let app = std::env::var("PHONEDRIVER_LIVE_APP")
            .unwrap_or_else(|_| "dev.phonedriver.testbed".into());
        let hashes = std::env::var("PHONEDRIVER_LIVE_HASHES").unwrap_or_default();
        let infos = HashMap::new();
        let adb = Adb::from_socket_spec(None);
        let mut held = Vec::new();
        let reads = std::env::var("PHONEDRIVER_LIVE_READS")
            .ok()
            .and_then(|n| n.parse().ok())
            .unwrap_or(20);
        for _ in 0..reads {
            let read = read(&adb, &serial, &app, 2.625, &hashes, &infos)
                .await
                .unwrap()
                .unwrap();
            held.push(read.held.as_millis());
            println!("nodes with a line: {}", read.made.len());
        }
        held.sort_unstable();
        println!("held ms, sorted: {held:?}; median {}", held[held.len() / 2]);
    }
}
