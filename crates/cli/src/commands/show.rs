use super::*;

pub(super) async fn screen_now(
    client: &mut Client,
    with: &(dyn Fn(Value) -> Value + Sync),
) -> Option<String> {
    let reply = client.call("snapshot", with(json!({}))).await.ok()?;
    reply["text"].as_str().map(str::to_string)
}

/// `record`: where a started recording goes, or the finished file with its length, size and steps file.
pub(crate) fn show_record(result: &Value) -> String {
    let path = result["path"].as_str().unwrap_or_default();
    let Some(ms) = result["ms"].as_u64() else {
        let mut out = format!("recording the screen to {path}; `phonedriver record stop` ends it");
        if let Some(fps) = result["fps"].as_u64() {
            out.push_str(&format!(" and makes the {fps} fps copy"));
            if result["ripples"] == true {
                out.push_str(" with tap ripples");
            }
        }
        return out;
    };
    let bytes = result["bytes"].as_u64().unwrap_or(0);
    let size = if bytes >= 1_000_000 {
        format!("{:.1} MB", bytes as f64 / 1e6)
    } else {
        format!("{} kB", bytes.div_ceil(1000))
    };
    let mut frames = format!("{} frames", result["frames"]);
    if let Some(fps) = result["fps"].as_u64() {
        frames.push_str(&format!(
            " at {fps} fps ({} from the device)",
            result["pictures"]
        ));
    }
    let mut out = format!(
        "{path}\n{:.1} s, {}x{}, {frames}, {size}",
        ms as f64 / 1000.0,
        result["width"],
        result["height"],
    );
    if let Some(steps) = result["steps_path"].as_str() {
        out.push_str(&format!(
            "\nsteps: {} with their times in {steps}",
            result["steps"]
        ));
    }
    if let Some(drawn) = result["ripples"].as_u64() {
        let taps = if drawn == 1 { "tap" } else { "taps" };
        out.push_str(&format!("\nripples: {drawn} {taps} drawn"));
    }
    if let Some(why) = result["uncomposed"].as_str() {
        out.push_str(&format!(
            "\nno copy was made ({why}): the file is the device's own recording"
        ));
    }
    if let Some(why) = result["early"].as_str() {
        out.push_str(&format!("\nended early: {why}"));
    }
    out
}

/// `logs`: the crash first, then how many earlier lines were left out, then the lines.
pub(crate) fn show_logs(result: &Value, seconds: u64) -> String {
    let app = result["app"].as_str().unwrap_or_default();
    let output = result["output"].as_str().unwrap_or_default();
    let mut out = Vec::new();
    if let Some(crash) = result["crash"].as_str() {
        out.push(format!("crashed: {crash}"));
    }
    match result["omitted"].as_u64() {
        Some(n) if n > 0 => out.push(format!(
            "… {n} earlier lines (narrow them with grep, or set head to 0 for all)"
        )),
        _ => {}
    }
    match result["framework"].as_u64() {
        Some(n) if n > 0 => out.push(format!(
            "… {n} framework lines left out (a grep or a head brings them back)"
        )),
        _ => {}
    }
    if !output.is_empty() {
        out.push(output.to_string());
    }
    if out.is_empty() {
        return format!("no log lines from {app} in the last {seconds} s");
    }
    out.join("\n")
}

/// `logs --net`: how many earlier requests were left out, then a line each, newest last.
pub(crate) fn show_requests(result: &Value, failed: bool) -> String {
    let lines: Vec<&str> = result["requests"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if lines.is_empty() {
        let what = if failed {
            "no request failed"
        } else {
            "no requests were seen"
        };
        return format!(
            "{what} in this session; requests are seen from a page in Chrome or in a debug build's web view (Android), and from an app launched with `launch <app> --net` (iOS Simulator, an iPhone on the cable)"
        );
    }
    let mut out = Vec::new();
    if let Some(n) = result["omitted"].as_u64().filter(|n| *n > 0) {
        out.push(format!("… {n} earlier requests (set head to 0 for all)"));
    }
    out.extend(lines.iter().map(|l| l.to_string()));
    if result["paths_left_out"] == true {
        out.push(crate::wire::PATHS_NOTE.to_string());
    }
    out.join("\n")
}

/// `notifications`: a line each, newest first, and how many more there are.
pub(crate) fn show_notifications(result: &Value) -> String {
    let mut lines: Vec<String> = result["lines"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|l| l.as_str().map(String::from))
        .collect();
    if lines.is_empty() {
        return "no notifications".into();
    }
    match result["more"].as_u64() {
        Some(more) if more > 0 => lines.push(format!("and {more} older: raise `--limit`")),
        _ => {}
    }
    lines.join("\n")
}

/// `network`: one line for each network, then private DNS and always-on VPN, then the fields the platform did not give.
pub(crate) fn show_network(result: &Value) -> String {
    let list = |v: &Value| {
        v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str())
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .unwrap_or_default()
    };
    let networks = result["networks"].as_array().cloned().unwrap_or_default();
    let mut out = Vec::new();
    if networks.is_empty() {
        out.push("no network is up".to_string());
    }
    for n in &networks {
        let mut line = format!(
            "{} {}{}",
            n["id"],
            list(&n["transports"]).replace(',', "+"),
            if n["default"] == true {
                " (default)"
            } else {
                ""
            }
        );
        if let Some(owner) = n["owner"].as_str() {
            line.push_str(&format!(" of {owner}"));
        }
        if let Some(interface) = n["interface"].as_str() {
            line.push_str(&format!(" on {interface}"));
        }
        if n["uids"].as_array().is_some_and(|u| !u.is_empty()) {
            line.push_str(&format!(" for uids {}", list(&n["uids"])));
        }
        if let Some(under) = n["underlying"].as_array().filter(|u| !u.is_empty()) {
            let ids: Vec<String> = under.iter().map(|u| u.to_string()).collect();
            line.push_str(&format!(" over {}", ids.join(",")));
        }
        match list(&n["dns"]).as_str() {
            "" => line.push_str(" · dns not given"),
            dns => line.push_str(&format!(" · dns {dns}")),
        }
        out.push(line);
    }
    let missing: Vec<&str> = result["missing"]
        .as_array()
        .map(|a| a.iter().filter_map(|x| x.as_str()).collect())
        .unwrap_or_default();
    let given = |field: &str, text: String| (!missing.contains(&field)).then_some(text);
    let lines = [
        given(
            "private DNS",
            format!(
                "private dns {}",
                result["private_dns"].as_str().unwrap_or("?")
            ),
        ),
        given(
            "always-on VPN app",
            format!(
                "always-on vpn {}",
                result["always_on_vpn"].as_str().unwrap_or("none")
            ),
        ),
        given(
            "always-on VPN lockdown",
            format!(
                "lockdown {}",
                if result["lockdown"] == true {
                    "on"
                } else {
                    "off"
                }
            ),
        ),
    ];
    out.extend(lines.into_iter().flatten());
    if !missing.is_empty() {
        out.push(format!("not given: {}", missing.join(", ")));
    }
    out.join("\n")
}

/// `page`: the title and address, then the page's lines, then what was left out and how to get it.
pub(crate) fn show_page(result: &Value, grep: Option<&str>) -> String {
    let text = result["text"].as_str().unwrap_or_default();
    let mut out = format!(
        "page \"{}\" {}",
        result["title"].as_str().unwrap_or_default(),
        result["url"].as_str().unwrap_or_default()
    );
    match (text.is_empty(), grep) {
        (true, Some(words)) => out.push_str(&format!("\nno line of the page has \"{words}\"")),
        (true, None) => out.push_str("\nthe page has no text"),
        (false, _) => {
            out.push('\n');
            out.push_str(text);
        }
    }
    let left = result["omitted_lines"].as_u64().unwrap_or(0);
    let chars = result["omitted_chars"].as_u64().unwrap_or(0);
    if chars > 0 {
        let what = match left {
            0 => format!("{chars} more characters of this line"),
            1 => format!("1 more line ({chars} characters)"),
            n => format!("{n} more lines ({chars} characters)"),
        };
        out.push_str(&format!(
            "\n… {what}\nhint: `--grep words` keeps only the lines with them, `--all` prints everything"
        ));
    }
    out
}

/// `setting`: the matching lines of a search, `key = value` for a read, `ok key = value` and the screen change for
/// a write, or the action line of an opened screen.
pub(crate) fn show_setting(result: &Value, asked: &str, json: bool) -> Result<String, Failure> {
    if json {
        return Ok(result.to_string());
    }
    if let Some(lines) = result["lines"].as_array() {
        let mut out: Vec<String> = lines
            .iter()
            .filter_map(|l| l.as_str().map(String::from))
            .collect();
        if out.is_empty() {
            return Ok(format!(
                "no setting matches {asked:?}; try one other word, or `shell`"
            ));
        }
        match result["more"].as_u64() {
            Some(n) if n > 0 => out.push(format!("… {n} more; add a word to narrow")),
            _ => {}
        }
        return Ok(out.join("\n"));
    }
    let was = |key: &str| match result["was"].as_str().or(result["was"][key].as_str()) {
        Some(before) => format!(" (was {before})"),
        None => String::new(),
    };
    let mut out = if let Some(lines) = result["restored"].as_array() {
        if lines.is_empty() {
            return Ok("nothing to restore: no setting phonedriver changed on this device is still changed".into());
        }
        lines
            .iter()
            .map(|l| {
                let text = |name: &str| l[name].as_str().unwrap_or_default();
                let (key, value, before) = (text("key"), text("value"), text("was"));
                match text("state") {
                    "restored" => format!("ok {key} = {value} (was {})", text("from")),
                    "already" => format!("{key} = {value} already"),
                    "kept" => format!(
                        "kept {key} = {value}: someone changed it since phonedriver did (before that: {before})"
                    ),
                    "needs_force" => format!(
                        "kept {key} = {value}: its user must confirm this setting; `--force` writes {before} when they asked for that"
                    ),
                    _ => format!("NOT restored {key} = {value} (before: {before}): {}", text("why")),
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    } else if let Some(values) = result["values"].as_object() {
        values
            .iter()
            .map(|(k, v)| format!("ok {k} = {}{}", v.as_str().unwrap_or_default(), was(k)))
            .collect::<Vec<_>>()
            .join("\n")
    } else if let Some(key) = result["key"].as_str() {
        let value = result["value"].as_str().unwrap_or_default();
        if result.get("action").is_none() {
            return Ok(match result["hint"].as_str() {
                Some(hint) => format!("{key} = {value}\nnote: {hint}"),
                None => format!("{key} = {value}"),
            });
        }
        format!("ok {key} = {value}{}", was(key))
    } else {
        return show_action(result, false);
    };
    let Some(action) = result.get("action") else {
        return Ok(out);
    };
    if action["changed"] == true {
        let seen = show_action(action, false)?;
        let seen = seen
            .strip_prefix("ok set")
            .or(seen.strip_prefix("ok restored"))
            .unwrap_or(&seen);
        out.push_str("\nscreen: ");
        out.push_str(seen.trim_start_matches(" · "));
    }
    Ok(out)
}

pub(super) fn order_texts(list: &Value) -> Vec<String> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|o| o.as_str().map(str::to_string))
        .collect()
}

/// Writes the orders in force when a run is saved (the session's, then the save's own `--expect`) onto each action
/// step, so a replay meets the same interruptions the same way (decision D152).
pub(super) fn keep_orders(
    steps: &mut [Value],
    session: &Value,
    own: &[String],
) -> Result<(), String> {
    use phonedriver_core::orders::{Order, merged};
    let held = Order::parse_all(&order_texts(session))?;
    let all = merged(&held, &Order::parse_all(own)?);
    if all.is_empty() {
        return Ok(());
    }
    for step in steps.iter_mut().filter(|s| s["method"] == "act") {
        let own = Order::parse_all(&order_texts(&step["expect"]))?;
        let all: Vec<String> = merged(&own, &all).iter().map(ToString::to_string).collect();
        step["expect"] = json!(all);
    }
    Ok(())
}

/// A replayed step's saved orders go before the call's own, as a session's go before a call's.
pub(super) fn add_saved_orders(params: &mut Value, saved: &Value) -> Result<(), String> {
    use phonedriver_core::orders::{Order, merged};
    if saved.as_array().is_none_or(Vec::is_empty) {
        return Ok(());
    }
    let kept = Order::parse_all(&order_texts(saved))
        .map_err(|why| format!("a step's saved orders are not valid: {why}"))?;
    let call = Order::parse_all(&order_texts(&params["expect"]))?;
    let all: Vec<String> = merged(&kept, &call)
        .iter()
        .map(ToString::to_string)
        .collect();
    params["expect"] = json!(all);
    Ok(())
}

pub(super) fn show_orders(reply: &Value, cleared: bool, set: bool) -> String {
    let orders: Vec<&str> = reply["orders"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let body = orders.join("\n");
    match (cleared, set, orders.is_empty()) {
        (true, ..) => "ok standing orders cleared".to_string(),
        (_, true, _) => format!("ok standing orders set ({})\n{body}", orders.len()),
        (_, _, true) => "no standing orders".to_string(),
        _ => body,
    }
}

/// ` · animating: @e12` for what kept moving by itself while the action settled, or nothing (D154). A region no
/// element holds is `the 281x216 region at 17,706`: size, then where its corner is.
pub(super) fn animating_words(animating: &[crate::wire::Animating]) -> String {
    if animating.is_empty() {
        return String::new();
    }
    let named: Vec<String> = animating
        .iter()
        .map(|a| match a.r#ref {
            Some(r) => format!("@{r}"),
            None => format!(
                "the {}x{} region at {},{}",
                a.region.w.round(),
                a.region.h.round(),
                a.region.x.round(),
                a.region.y.round()
            ),
        })
        .collect();
    format!(" · animating: {}", named.join(", "))
}

/// A reply's requests, each as `net <method> <path> <status> in <time>` (decision D214).
pub(super) fn net_lines(result: &Value) -> Vec<String> {
    result["net"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|line| format!("net {line}"))
        .collect()
}

/// A reply's `perf` line: what the action cost the app, printed only when it was notable (decision D445).
pub(super) fn perf_lines(result: &Value) -> Vec<String> {
    let perf = &result["perf"];
    let Some(line) = perf["line"].as_str().filter(|l| !l.is_empty()) else {
        return Vec::new();
    };
    if perf["notable"] == true {
        vec![format!("perf {line}")]
    } else {
        Vec::new()
    }
}

/// `phonedriver routes`: the links and entry points, or what the fuzzer found (decisions D456, D457).
pub(super) fn counted(n: u64, thing: &str) -> String {
    if n == 1 {
        format!("1 {thing}")
    } else {
        format!("{n} {thing}s")
    }
}

pub(crate) fn show_routes(result: &Value) -> String {
    let app = result["app"].as_str().unwrap_or_default();
    if let Some(crashes) = result["crashes"].as_array() {
        let n = crashes.len();
        let unsent = match result["unsent"].as_u64() {
            Some(n) if n > 0 => format!(" ({n} more this device cannot send)"),
            _ => String::new(),
        };
        let mut head = format!(
            "routes {app} fuzzed {} with {} inputs{unsent} in {} s: {}",
            counted(result["links"].as_u64().unwrap_or(0), "link"),
            result["inputs"],
            result["seconds"],
            match n {
                0 => "no crash".to_string(),
                1 => "1 crash".to_string(),
                n => format!("{n} crashes"),
            }
        );
        if result["cut"] == true {
            head.push_str(" (stopped at the most inputs one run sends)");
        }
        let mut out = vec![head];
        out.extend(crashes.iter().filter_map(Value::as_str).map(str::to_string));
        return out.join("\n");
    }
    let links = result["links"].as_array().cloned().unwrap_or_default();
    let entries = result["entries"].as_array().cloned().unwrap_or_default();
    let mut out = vec![format!(
        "routes {app}: {}, {}",
        counted(links.len() as u64, "link"),
        counted(entries.len() as u64, "entry point")
    )];
    for l in &links {
        out.push(format!(
            "link {}  {}",
            l["address"].as_str().unwrap_or_default(),
            l["activity"].as_str().unwrap_or_default()
        ));
    }
    for e in &entries {
        let answers: Vec<&str> = e["answers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        out.push(format!(
            "entry {} {} answers {}",
            e["kind"].as_str().unwrap_or_default(),
            e["name"].as_str().unwrap_or_default(),
            answers.join(", ")
        ));
    }
    out.join("\n")
}

/// `phonedriver drain`: the counters kept, or what the app cost (decision D450).
pub(crate) fn show_drain(result: &Value) -> String {
    if result["begun"] == true {
        let held = match result["wake_locks"].as_u64() {
            Some(n) => format!("uid {}, {n} wake locks held now", result["uid"]),
            None => match result["pid"].as_u64() {
                Some(pid) => format!("process {pid}"),
                None => "not running now".to_string(),
            },
        };
        return format!(
            "drain {} baseline kept ({held})",
            result["app"].as_str().unwrap_or_default()
        );
    }
    format!("drain {}", result["line"].as_str().unwrap_or_default())
}

/// `phonedriver storage`: the baseline taken, or what changed since it (decision D453).
pub(crate) fn show_storage(result: &Value) -> String {
    let app = result["app"].as_str().unwrap_or_default();
    let mut unread = String::new();
    if let Some(dbs) = result["unread_databases"]
        .as_array()
        .filter(|d| !d.is_empty())
    {
        let names: Vec<&str> = dbs.iter().filter_map(Value::as_str).collect();
        unread = format!(
            "\nno sqlite3 on this device, so its tables are not read: {} (file sizes only)",
            names.join(", ")
        );
    }
    if result["begun"] == true {
        return format!(
            "storage {app} baseline kept: {} preference entries, {} files, {} tables{unread}",
            result["preferences"], result["files"], result["tables"]
        );
    }
    let changes: Vec<&str> = result["changes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if changes.is_empty() {
        return format!("storage {app} no change since the baseline{unread}");
    }
    format!(
        "storage {app} {} changes since the baseline\n{}{unread}",
        changes.len(),
        changes.join("\n")
    )
}

/// `phonedriver perf`: what the session's measured actions cost, the notable ones named (decision D446).
pub(crate) fn show_perf(result: &Value) -> String {
    let measured = result["measured"].as_u64().unwrap_or(0);
    let unread = result["unmeasured"].as_u64().unwrap_or(0);
    let notable = result["notable"].as_array().cloned().unwrap_or_default();
    if measured == 0 {
        let unread = match unread {
            0 => String::new(),
            n => format!(" ({n} could not be read)"),
        };
        return format!(
            "perf no action measured yet{unread}: run them with `--expect perf`, or set `phonedriver expect perf` for the session"
        );
    }
    let mut head = format!(
        "perf {} measured, {} notable",
        plural(measured, "action"),
        notable.len()
    );
    if unread > 0 {
        head.push_str(&format!(", {unread} could not be read"));
    }
    let mut out = vec![head];
    for n in &notable {
        out.push(format!(
            "  step {} {}: {}",
            n["step"],
            n["did"].as_str().unwrap_or_default(),
            n["line"].as_str().unwrap_or_default()
        ));
    }
    let mut tail = Vec::new();
    if let (Some(a), Some(b)) = (
        result["mem_first_mb"].as_u64(),
        result["mem_last_mb"].as_u64(),
    ) {
        tail.push(format!("memory {a} to {b} MB over the session"));
    }
    if let Some(w) = result["worst_ms"].as_u64() {
        tail.push(format!(
            "worst frame {w} ms (step {})",
            result["worst_step"]
        ));
    }
    if !tail.is_empty() {
        out.push(tail.join(", "));
    }
    if let Some(why) = result["frames_unread"].as_str() {
        out.push(format!("frame times: {why}"));
    }
    out.join("\n")
}

/// The hint under a tap whose frames moved and whose element lines did not: the two readings the tree cannot tell
/// apart, and the call that does (decision D1189).
pub(crate) const NO_CHANGE: &str = " · no change after ";
/// The points a reply says were tapped.
pub(crate) fn points_tapped(reply: &str) -> Vec<(f32, f32)> {
    reply
        .lines()
        .filter_map(|line| {
            let (x, y) = line
                .split_once("tapped at ")?
                .1
                .split(' ')
                .next()?
                .split_once(',')?;
            Some((x.parse().ok()?, y.parse().ok()?))
        })
        .collect()
}
pub(crate) const REDRAWN: &str = "hint: something drew but no listed element changed: the app showed the same state again (an error already shown) or ignored the tap; tap a button once more to tell: a change then means it ignored the first";

pub(crate) fn taps(summary: &str) -> bool {
    summary.starts_with("tapped") || summary.starts_with("long-pressed")
}

pub(crate) fn show_action(result: &Value, json: bool) -> Result<String, Failure> {
    if json {
        return Ok(result.to_string());
    }
    let r: ActionResult = decode(result)?;
    let unconfirmed =
        r.verified == Some(false) && r.summary.starts_with(crate::wire::NOT_CONFIRMED);
    let mut head = if unconfirmed {
        r.summary.clone()
    } else {
        format!("ok {}", r.summary)
    };
    match (&r.verified, &r.unverified) {
        _ if unconfirmed => {}
        (Some(true), _) => head.push_str(" · verified"),
        (Some(false), Some(u)) => head.push_str(&format!(" · NOT verified: {}", u.shows)),
        (Some(false), None) => head.push_str(" · NOT verified"),
        _ => {}
    }
    let mut redrawn = false;
    if r.settle_ms > 0 || r.settled {
        if !r.settled {
            // Benchmark passes p6 and p7 (2026-11-10, a slow emulator): 17 launches answered "not settled after", and
            // agents followed most of them with a snapshot or a screenshot to check lines that were already current.
            head.push_str(&format!(
                " · still animating after {}ms, read as it is now",
                r.settle_ms
            ));
            if let Some(b) = r.observation.still_changing {
                head.push_str(&format!(
                    " (still changing at {},{} {}x{})",
                    b.x.round(),
                    b.y.round(),
                    b.w.round(),
                    b.h.round()
                ));
            }
            if let Some(phonedriver_core::nochange::NoChange::Behind { ms }) = r.nochange {
                head.push_str(&format!("; {}", phonedriver_core::nochange::behind(ms)));
            }
        } else if let Some(why) = &r.nochange {
            head.push_str(&format!(" · {}", why.words(&r.summary)));
        } else if !r.changed {
            head.push_str(&format!("{NO_CHANGE}{}ms", r.settle_ms));
        } else if r.observation.kind == Kind::Full {
            head.push_str(" · new screen");
        } else if r.observation.text.is_empty() && r.verified.is_none() {
            redrawn = !r.observation.empty;
            head.push_str(if r.observation.empty {
                " · the screen changed"
            } else {
                " · no element changed"
            });
        }
    }
    if r.observation.loading && r.observation.kind != Kind::Full {
        head.push_str(" · still loading");
    }
    head.push_str(&animating_words(&r.animating));
    if r.moving {
        head.push_str(" · the screen was already changing when the tap began");
    }
    if r.woke {
        head.push_str(" · woke the screen first");
    }
    if r.unlocked {
        head.push_str(" · swiped the lock screen away first");
    }
    let mut out = head;
    let net = net_lines(result);
    for line in net.iter().chain(&perf_lines(result)) {
        out.push('\n');
        out.push_str(line);
    }
    for row in &r.rows {
        out.push_str("\n  ");
        out.push_str(row);
    }
    if !r.observation.text.is_empty() {
        out.push('\n');
        if !r.rows.is_empty() {
            out.push_str(if r.observation.kind == Kind::Full {
                "screen now:\n"
            } else {
                "screen now, against what you last saw:\n"
            });
        }
        out.push_str(&r.observation.text);
    }
    if let Some(crash) = &r.crashed {
        out.push('\n');
        let device = r.observation.header.device.as_ref();
        let simulator = device.is_some_and(|d| d.id.starts_with("sim:"));
        out.push_str(&fault_lines(crash, simulator));
    }
    if r.observation.empty {
        if let Some(u) = &r.unverified {
            out.push_str("\nhint: ");
            out.push_str(&u.hint);
        }
        out.push('\n');
        out.push_str(EMPTY_SCREEN);
        return Ok(out);
    }
    if let Some(u) = &r.untouched {
        out.push_str(&format!("\nhint: none of the last {} taps changed anything, so the Simulator may not be delivering touches: run `phonedriver doctor --device {}` to check", u.taps, u.device));
    } else if let Some(n) = r.unchanged_repeats {
        out.push_str(&format!("\nhint: this changed nothing {n} times in a row, so do not repeat it: `phonedriver screenshot` shows the screen, or act on another target; a person can run `phonedriver bug --html`"));
    } else if let Some(why) = &r.nochange {
        if let Some(hint) = why.hint().filter(|_| r.settled) {
            out.push_str("\nhint: ");
            out.push_str(&hint);
        }
    } else if redrawn && net.is_empty() && taps(&r.summary) {
        out.push('\n');
        out.push_str(REDRAWN);
    } else if r.settled
        && !r.changed
        && matches!(r.summary.as_str(), "pressed landscape" | "pressed portrait")
    {
        out.push_str("\nhint: the screen did not turn: it was already that way, or the app in front supports one orientation only (an iPhone's home screen, most launchers)");
    } else if r.settled && !r.changed && r.summary == "pressed lock" {
        out.push_str("\nhint: a locked screen shows nothing to read: the next action wakes it, and `phonedriver screenshot` shows the picture");
    } else if r.settled && !r.changed && !r.animating.is_empty() {
        out.push_str("\nhint: nothing changed outside what keeps moving, and a change inside it is not watched: `phonedriver screenshot` shows the picture");
    } else if r.settled && !r.changed && net.is_empty() && taps(&r.summary) {
        out.push_str("\nhint: nothing changed; the tap may have missed, the app may still be working (`wait` for what you expect), or it changed only what the element list does not show (a web checkbox): `phonedriver screenshot` shows the picture");
    } else if r.settled
        && !r.changed
        && net.is_empty()
        && !matches!(
            r.summary.as_str(),
            "screen settled" | "keyboard already hidden"
        )
    {
        out.push_str(
            "\nhint: nothing changed on screen: `phonedriver screenshot` shows the picture",
        );
    }
    if let Some(u) = &r.unverified {
        out.push_str("\nhint: ");
        out.push_str(&u.hint);
    }
    Ok(out)
}
