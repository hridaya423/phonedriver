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

#[cfg(test)]
mod tests {
    use super::*;

    const GFX: &str = "Applications Graphics Acceleration Info:
Uptime: 4111098 Realtime: 4111098

** Graphics info for pid 4242 [dev.phonedriver.testbed] **

Stats since: 4101000000000ns
Total frames rendered: 31
Janky frames: 9 (29.03%)
Janky frames (legacy): 9 (29.03%)
50th percentile: 9ms
90th percentile: 61ms
95th percentile: 77ms
99th percentile: 81ms
Number Missed Vsync: 2
Number Slow UI thread: 7
HISTOGRAM: 5ms=3 6ms=7 7ms=12 8ms=0 17ms=1 61ms=3 77ms=4 81ms=1
GPU HISTOGRAM: 5ms=3 6ms=7 150ms=2
";

    const MEM: &str = "VmRSS:\t  134144 kB\n";

    #[test]
    fn the_command_resets_after_the_memory_read_and_not_at_all_when_it_only_reads() {
        assert!(command("a.b", true).ends_with("dumpsys gfxinfo a.b reset"));
        assert!(!command("a.b", false).contains("reset"));
        assert!(command("a.b", false).contains("/proc/$(pidof a.b"));
    }

    #[test]
    fn frames_janky_frames_and_the_worst_frame_come_from_the_report_not_the_gpu_histogram() {
        let out = format!("{GFX}{MARK}\n{MEM}");
        let r = parse(&out, false, true);
        assert_eq!((r.frames, r.janky, r.worst_ms, r.slow_ui), (31, 9, 81, 7));
        assert_eq!(r.memory_kb, Some(134_144));
        assert!(r.emulator);
    }

    #[test]
    fn a_read_with_a_reset_takes_the_memory_from_before_the_mark() {
        let out = format!("{MEM}{MARK}\n{GFX}");
        let r = parse(&out, true, false);
        assert_eq!(r.memory_kb, Some(134_144));
        assert!(!r.emulator);
    }

    const FRAMES: &str = "---PROFILEDATA---
Flags,FrameTimelineVsyncId,IntendedVsync,Vsync,InputEventId,HandleInputStart,FrameCompleted,
0,226746,4775000000000,4775000000000,-194766725,4775002000000,4775048000000,
1,226760,4775016000000,4775016000000,0,4775916000000,4775950000000,
---PROFILEDATA---

Window: dev.phonedriver.testbed/dialog
---PROFILEDATA---
Flags,FrameTimelineVsyncId,IntendedVsync,Vsync,InputEventId,HandleInputStart,FrameCompleted,
0,226767,4775017000000,4775167000000,0,4775166500000,4775188000000,
0,226796,4775183000000,4775183000000,0,4775188000000,4775258000000,
---PROFILEDATA---
";

    #[test]
    fn the_longest_wait_of_a_due_frame_for_the_ui_thread_comes_from_the_frame_list() {
        assert!(command("a.b", false).contains("dumpsys gfxinfo a.b framestats;"));
        let out = format!("{GFX}{FRAMES}{MARK}\n{MEM}");
        let r = parse(&out, false, true);
        assert_eq!(r.stall_ms, Some(150), "a flagged frame does not count");
        assert_eq!((r.frames, r.worst_ms), (31, 81));
        let none = format!("{GFX}{MARK}\n{MEM}");
        assert_eq!(parse(&none, false, true).stall_ms, None);
    }

    #[test]
    fn an_app_with_no_process_prints_nothing_to_read() {
        let none =
            format!("No process found for: a.b\n{MARK}\ngrep: /proc//status: No such file\n");
        assert_eq!(parse(&none, false, false), Reading::default());
    }
}
