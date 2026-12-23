//! An app's frames and memory out of `dumpsys gfxinfo` and `dumpsys meminfo` (decision D447).

use phonedriver_core::perf::Reading;

const MARK: &str = "--- phonedriver memory";

/// One shell command that prints the frame statistics, the mark, and the app's resident memory. With `reset` the
/// frame counters start again at the end, so the next read counts what came after. `dumpsys meminfo` took 0.5 to
/// 1.2 s a read on an API 37 emulator and `/proc/<pid>/status` about 0.1 s in the same call as `gfxinfo`.
pub fn command(package: &str, reset: bool) -> String {
    let memory = format!("grep VmRSS /proc/$(pidof {package} | cut -d' ' -f1)/status");
    if reset {
        format!("{memory}; echo '{MARK}'; dumpsys gfxinfo {package} reset")
    } else {
        format!("dumpsys gfxinfo {package} framestats; echo '{MARK}'; {memory}")
    }
}

/// The reading in the output of [`command`]. An app with no process reads as no frames and no memory.
pub fn parse(output: &str, reset: bool, emulator: bool) -> Reading {
    let (first, second) = output.split_once(MARK).unwrap_or((output, ""));
    let (gfx, mem) = if reset {
        (second, first)
    } else {
        (first, second)
    };
    let (frames, janky, worst_ms, slow_ui) = frames(gfx);
    Reading {
        frames,
        janky,
        worst_ms,
        slow_ui,
        memory_kb: memory(mem),
        emulator,
        stall_ms: stall(gfx),
        frames_unread: None,
        ..Reading::default()
    }
}

/// The longest a frame waited after it was due for the UI thread to begin it, from the frame lists `framestats`
/// prints. A frame the platform flags, such as a window's first layout, is not counted, as its documentation says.
fn stall(gfx: &str) -> Option<u32> {
    let mut columns: Option<(usize, usize)> = None;
    let mut worst: Option<u64> = None;
    for line in gfx.lines() {
        let fields: Vec<&str> = line.trim().trim_end_matches(',').split(',').collect();
        if fields[0] == "Flags" {
            let at = |name| fields.iter().position(|f| *f == name);
            columns = at("IntendedVsync").zip(at("HandleInputStart"));
        } else if fields[0] == "---PROFILEDATA---" {
            columns = None;
        } else if let Some((due, began)) = columns
            && fields[0] == "0"
        {
            let ns = |i: usize| fields.get(i)?.parse::<u64>().ok();
            if let (Some(due), Some(began)) = (ns(due), ns(began)) {
                worst = worst.max(Some(began.saturating_sub(due)));
            }
        }
    }
    worst.map(|ns| u32::try_from((ns + 500_000) / 1_000_000).unwrap_or(u32::MAX))
}

fn number(line: &str, label: &str) -> Option<u32> {
    let rest = line.trim().strip_prefix(label)?;
    rest.trim()
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

fn frames(gfx: &str) -> (u32, u32, u32, u32) {
    let mut frames = 0;
    let mut janky = 0;
    let mut worst = 0;
    let mut slow_ui = 0;
    for line in gfx.lines() {
        if let Some(n) = number(line, "Total frames rendered:") {
            frames = n;
        } else if let Some(n) = number(line, "Janky frames:") {
            janky = n;
        } else if let Some(n) = number(line, "Number Slow UI thread:") {
            slow_ui = n;
        } else if let Some(rest) = line.trim().strip_prefix("HISTOGRAM:") {
            worst = rest
                .split_whitespace()
                .filter_map(|bucket| {
                    let (ms, count) = bucket.split_once("ms=")?;
                    if count.parse::<u32>().ok()? == 0 {
                        return None;
                    }
                    ms.parse().ok()
                })
                .max()
                .unwrap_or(0);
        }
    }
    (frames, janky, worst, slow_ui)
}

fn memory(mem: &str) -> Option<u64> {
    mem.lines().find_map(|line| {
        let rest = line.trim().strip_prefix("VmRSS:")?;
        rest.split_whitespace().next()?.parse().ok()
    })
}
