//! Source Sight for Jetpack Compose (decision D497): the line of the app's code that made each semantics node on
//! screen. The slot table that holds it lives in the app's process, so a class the agent jar carries
//! (`ComposeSight`) is loaded there through the app's debugger, run once on the main thread, and answers with a JSON
//! string. The app is held for that one call only, and it is free again whenever the connection ends.

use std::time::{Duration, Instant};

use phonedriver_core::device::Result;
use phonedriver_core::error::Error;
use phonedriver_core::geometry::Rect;
use phonedriver_core::sight::Made;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::adb::Adb;
use crate::jdwp::{Arg, Jdwp};

const COMPOSE_VIEW: &str = "Landroidx/compose/ui/platform/AndroidComposeView;";
const ACTIVITY_THREAD: &str = "Landroid/app/ActivityThread;";
const STOP_LIMIT: Duration = Duration::from_secs(4);

/// What one read of an app's Compose screens gave.
#[derive(Debug)]
pub struct Read {
    pub made: Vec<Made>,
    pub held: Duration,
}

fn refused(detail: String) -> Error {
    Error::Refused { detail }
}

/// The compose nodes, as entries that name an element by where it is on screen.
pub fn made(json: &str, density: f32) -> Result<Vec<Made>> {
    let v: Value = serde_json::from_str(json)
        .map_err(|_| refused("Compose's answer from the app was not readable".into()))?;
    if let Some(e) = v["error"].as_str() {
        return Err(refused(format!(
            "Compose's slot table could not be read ({e}); phonedriver read Compose 1.9 (BOM 2025.10)"
        )));
    }
    let px = |b: &Value, i: usize| b[i].as_f64().unwrap_or(0.0) as f32 / density;
    Ok(v["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|n| {
            let (file, line) = n["at"].as_str()?.rsplit_once(':')?;
            let b = &n["b"];
            Some(Made {
                widget: n["fn"].as_str().unwrap_or("Composable").to_string(),
                file: file.to_string(),
                line: line.parse().ok()?,
                identifier: n["tag"].as_str().map(str::to_string),
                bounds: Some(Rect {
                    x: px(b, 0),
                    y: px(b, 1),
                    w: px(b, 2) - px(b, 0),
                    h: px(b, 3) - px(b, 1),
                }),
                exact: true,
                ..Made::default()
            })
        })
        .collect())
}

/// Reads the source lines of the Compose nodes `app` shows, or nothing when it has no Compose on screen. `hashes`
/// are the package hashes of the app's own code, joined by commas.
pub async fn read(
    adb: &Adb,
    serial: &str,
    app: &str,
    density: f32,
    hashes: &str,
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
    let stream = adb.open_jdwp(serial, pid).await.map_err(|_| {
        refused(format!(
            "{app} is not a debuggable build, so its Compose lines cannot be read"
        ))
    })?;
    let mut j = Jdwp::connect(stream).await?;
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
        let (adb, serial) = (adb.clone(), serial.to_string());
        tokio::spawn(async move { adb.shell(&serial, "dumpsys activity top").await })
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
    let answers = run(&mut j, thread, view_class, hashes).await;
    let _ = j.clear_break(request).await;
    let _ = j.resume(thread).await;
    let held = began.elapsed();
    trigger.abort();
    let mut made_all = Vec::new();
    for json in answers? {
        made_all.extend(made(&json, density)?);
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
    hashes: &str,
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
            Some("(Ljava/lang/Object;Ljava/lang/String;)Ljava/lang/String;"),
        )
        .await?;
    let hashes = j.string(hashes).await?;
    let mut out = Vec::new();
    for view in views {
        let answer = j
            .invoke_static(sight, thread, read, &[Arg::Object(view), Arg::Str(hashes)])
            .await?;
        out.push(j.string_value(answer.value).await?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_nodes_become_entries_placed_by_their_bounds_in_points_and_a_node_without_a_line_is_left_out()
     {
        let json = r#"{"nodes":[
            {"b":[0,100,1080,244],"tag":"compose_button","at":"ComposeScreen.kt:46","fn":"Button"},
            {"b":[10,300,110,420]},
            {"b":[0,0,200,100],"at":"ComposeScreen.kt:70"}],"groups":812}"#;
        let made = made(json, 2.0).unwrap();
        assert_eq!(made.len(), 2);
        assert_eq!(made[0].widget, "Button");
        assert_eq!(made[0].identifier.as_deref(), Some("compose_button"));
        assert_eq!(made[0].line, 46);
        assert_eq!(
            made[0].bounds,
            Some(Rect {
                x: 0.0,
                y: 50.0,
                w: 540.0,
                h: 72.0
            })
        );
        assert_eq!(made[1].widget, "Composable");
        assert!(made.iter().all(|m| m.exact && m.file == "ComposeScreen.kt"));
    }

    #[test]
    fn an_error_from_the_app_is_a_refusal_that_names_the_compose_version_read() {
        let e = made(r#"{"error":"java.lang.NoSuchMethodException: getX"}"#, 2.0)
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("NoSuchMethodException") && e.contains("BOM 2025.10"),
            "{e}"
        );
        assert!(made("nope", 2.0).is_err());
    }

    #[tokio::test]
    #[ignore = "needs an emulator: PHONEDRIVER_LIVE_SERIAL, with a debuggable Compose app in front"]
    async fn live_the_main_thread_is_held_for_a_short_read() {
        let serial = std::env::var("PHONEDRIVER_LIVE_SERIAL").unwrap();
        let app = std::env::var("PHONEDRIVER_LIVE_APP")
            .unwrap_or_else(|_| "dev.phonedriver.testbed".into());
        let hashes = std::env::var("PHONEDRIVER_LIVE_HASHES").unwrap_or_default();
        let adb = Adb::from_socket_spec(None);
        let mut held = Vec::new();
        for _ in 0..20 {
            let read = read(&adb, &serial, &app, 2.625, &hashes)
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
