import subprocess, sys, os

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
import limit

OUT = "target/verify-approval-guard"
os.makedirs(OUT, exist_ok=True)
BREAKS = {
 "B1-approval-on-every-batch-step": ("crates/cli/src/daemon/actor/wait.rs", "                        action,\n                        approval: p.approval.filter(|a| *a == Approval::Autonomous || i == 0),", "                        action,\n                        approval: p.approval,"),
 "B2-resume-from-step-zero": ("crates/cli/src/mcp.rs", "            from = held;\n        }\n    }", "            from = 0;\n        }\n    }"),
 "B2b-mrtr-retry-resumes-from-step-zero": ("crates/cli/src/mcp.rs", "            from = held.step;\n            earlier = held.earlier;", "            from = 0;\n            earlier = held.earlier;"),
 "B6b-mrtr-decline-taps": ("crates/cli/src/mcp.rs", "        Decision::Declined if on_page => Err(declined_on_the_page(asked, ran)),", "        Decision::Declined if on_page => Ok(Approval::Once),"),
 "B9-dismissed-tap-taps-on-the-open-connection": ("crates/cli/src/mcp.rs", "        Decision::Dismissed => Err(dismissed(Some(asked), ran)),", "        Decision::Dismissed => Ok(Approval::Once),"),
 "B10-an-instant-dismissal-is-not-taken-to-the-page": ("crates/cli/src/mcp.rs", "        if !unread(&reply, asked_at) {", "        if true {"),
 "B3-held-batch-never-cleared": ("crates/cli/src/mcp.rs", "        Some(open.remove(at))\n", "        let h = &open[at];\n        Some(Held {\n            key: h.key.clone(),\n            step: h.step,\n            earlier: h.earlier.clone(),\n            ran: h.ran.clone(),\n            asked: h.asked.clone(),\n            shown: h.shown.clone(),\n            page: h.page.clone(),\n            at: h.at,\n            asks: h.asks,\n        })\n"),
 "B4-any-retry-resumes-the-held-batch": ("crates/cli/src/mcp.rs", "open.iter().position(|h| h.key == key)?", "open.iter().position(|h| !h.key.is_empty() || key.is_empty())?"),
 "B5-session-approval-covers-every-category": ("crates/cli/src/daemon/guard.rs", "None if s.guard_allowed.contains(&category) => {", "None if !s.guard_allowed.is_empty() => {"),
 "B6-decline-taps-in-a-batch": ("crates/cli/src/mcp.rs", "        Decision::Declined => Err(declined_for(asked, ran)),", "        Decision::Declined => Ok(Approval::Once),"),
 "B7-type-submit-is-not-guarded": ("crates/cli/src/daemon/actor/approval.rs", "        let button = guard::submit_button(&now, field, &c.ask).cloned();", "        let button = guard::submit_button(&now, field, &c.ask)\n            .cloned()\n            .filter(|_| false);"),
 "B8-opt-in-categories-ignored": ("crates/cli/src/daemon/guard.rs", "category.always() || ask.contains(&category)", "category.always()"),
 "B11-a-used-once-covers-the-next-held-input": ("crates/cli/src/daemon/actor/approval.rs", ".filter(|a| !(self.once_spent && *a == Approval::Once));", ".filter(|_| true);"),
 "B12-a-call-the-guard-let-through-is-run-again": ("crates/cli/src/daemon/actor/calls.rs", "Err(e) if self.guarded_out && crate::daemon::dropped(&e) => Err", "Err(e) if false && crate::daemon::dropped(&e) => Err"),
 "B13-a-retry-takes-the-newest-question": ("crates/cli/src/mcp.rs", "open.iter().position(|h| h.key == key)?", "open.len().checked_sub(1)?"),
}
if len(sys.argv) != 2 or sys.argv[1] not in BREAKS:
    sys.exit("usage: breaks.py <" + "|".join(BREAKS) + ">")
name = sys.argv[1]
f, old, new = BREAKS[name]
src = open(f, "rb").read()
old, new = (t.encode().replace(b"\n", b"\r\n" if b"\r\n" in src else b"\n") for t in (old, new))
assert src.count(old) == 1, (name, src.count(old))
open(f, "wb").write(src.replace(old, new))
command = ["cargo", "test", "-p", "phonedriver", "--test", "all", "--", "guard_property::", "guard::two_guarded_taps"]
try:
    subprocess.run(command[:command.index("--")] + ["--no-run"], capture_output=True)
    code, out = limit.run(command, f"{OUT}/break-{name}.txt")
finally:
    open(f, "wb").write(src)
status = limit.report(name, code, out)
for l in out.splitlines():
    if l.startswith("test ") or l.startswith("Test failed") or "error[" in l or "error:" in l:
        print("   ", l[:300])
sys.exit(status)
