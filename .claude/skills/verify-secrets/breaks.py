import os, subprocess, sys

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
import limit

OUT = "target/verify-secrets"
BREAKS = {
    "B1-replies-are-not-masked": ("crates/cli/src/daemon/mod.rs", "        secrets::hide(&mut result, &secrets);\n", ""),
    "B2-a-secret-is-forgotten-after-its-own-call": ("crates/cli/src/daemon/secrets.rs", "if secret.chars().count() >= REMEMBERED_FROM {", "if secret.is_empty() {"),
    "B3-a-batch-step-is-not-read": ("crates/cli/src/daemon/secrets.rs", '"batch" => params["steps"]', '"batches" => params["steps"]'),
    "B4-a-shell-command-is-not-read": ("crates/cli/src/daemon/secrets.rs", '"shell" if params["secret"] == true', '"shell" if params["secret"] == 1'),
    "B5-the-trace-keeps-typed-text": ("crates/cli/src/daemon/trace.rs", 'action["text"] = length(if secret { "secret_len" } else { "text_len" }, &text);', "let _ = (secret, text);"),
    "B6-the-trace-keeps-a-secret-command": ("crates/cli/src/daemon/trace.rs", 'p["command"] = length("secret_len", &s);', "let _ = s;"),
    "B7-debug-prints-typed-text": ("crates/core/src/device/mod.rs", 'write!(f, "{mode}({} chars)", text.chars().count())', 'write!(f, "{mode}({text})")'),
    "B8-debug-prints-a-shell-command": ("crates/core/src/device/mod.rs", 'write!(f, "Shell({} chars)", self.command.chars().count())', 'write!(f, "Shell({})", self.command)'),
    "B9-a-failed-step-leaves-the-old-focus-trusted": ("crates/cli/src/daemon/actor/act.rs", "s.last.as_ref().filter(|_| !s.unsure).and_then(focused)", "s.last.as_ref().and_then(focused)"),
    "B11-the-steps-file-of-a-recording-is-not-masked": ("crates/cli/src/daemon/actor/act.rs", "taping.step(began, &self.secrets.masked(&result.summary), result.at);", "taping.step(began, &result.summary, result.at);"),
    "B12-a-handoff-says-a-secret-in-its-progress-line": ("crates/cli/src/daemon/actor/wait.rs", "self.notices.masked(&h.what)", "h.what"),
    "B13-the-trace-keeps-what-a-person-typed": ("crates/cli/src/daemon/trace.rs", 'p["input"]["text"] = length("text_len", &t);', "let _ = t;"),
    "B14-an-end-event-keeps-its-lines-unmasked": ("crates/cli/src/daemon/mod.rs", "secrets::hide_value(&mut lines, secrets);", ""),
    "B15-a-taught-step-line-keeps-a-secret": ("crates/cli/src/daemon/actor/teach.rs", "sink.send(self.secrets.masked(&line))", "sink.send(line)"),
    "B16-the-trace-keeps-a-remark-unmasked": ("crates/cli/src/daemon/trace.rs", "super::secrets::hide_value(&mut said, secrets);", ""),
    "B17-a-watch-keeps-paths-and-crash-words-after-a-password": ("crates/cli/src/daemon/actor/ghost.rs", "self.hide |= now.elements.iter().any(|e| secret_field::kind(e).is_some());", "self.hide |= now.elements.is_empty() && false;"),
    "B18-the-layout-lines-are-not-masked": ("crates/cli/src/daemon/secrets.rs", 'if key != "data_b64" {', 'if key != "data_b64" && key != "layout" {'),
    "B19-a-value-ios-cut-is-not-marked": ("crates/core/src/raw.rs", "Some(v) if platform == Platform::Ios && v.encode_utf16().count() == IOS_VALUE_UNITS => {", "Some(v) if platform == Platform::Ios && v.is_empty() => {"),
    "B20-a-crash-in-a-failure-is-added-after-the-mask": ("crates/cli/src/daemon/mod.rs", '        if let Some(at) = settles.iter().position(|v| v.get("fault").is_some()) {\n            let mut note = settles.remove(at);\n            if let Err(e) = &mut result\n                && let Some(data) = e.data.as_object_mut()\n            {\n                data.insert("fault".into(), note["fault"].take());\n            }\n        }\n        let secrets = self.secrets.with(carried);\n        if matches!(method, "journal" | "teach")\n            && let Ok(reply) = &mut result\n            && let Some(steps) = reply.get_mut("steps")\n        {\n            secrets::left_to_a_person(steps, &secrets);\n        }\n        secrets::hide(&mut result, &secrets);\n', '        let secrets = self.secrets.with(carried);\n        if matches!(method, "journal" | "teach")\n            && let Ok(reply) = &mut result\n            && let Some(steps) = reply.get_mut("steps")\n        {\n            secrets::left_to_a_person(steps, &secrets);\n        }\n        secrets::hide(&mut result, &secrets);\n        if let Some(at) = settles.iter().position(|v| v.get("fault").is_some()) {\n            let mut note = settles.remove(at);\n            if let Err(e) = &mut result\n                && let Some(data) = e.data.as_object_mut()\n            {\n                data.insert("fault".into(), note["fault"].take());\n            }\n        }\n'),
    "B21-one-or-two-characters-before-an-ios-cut-are-kept": ("crates/cli/src/daemon/actor/ops.rs", "let tree = &*self.secrets.without_cut_heads(tree);", ""),
    "B22-a-persona-password-is-not-read": ("crates/cli/src/daemon/secrets.rs", ".map(|p| p.password.to_string()),", ".map(|_| String::new()),"),
    "B10-plain-text-goes-into-a-password-field": ("crates/cli/src/daemon/actor/act.rs", "    if !secret\n        && !text.is_empty()\n        && let Some((f, kind)) = field", "    if false\n        && let Some((f, kind)) = field"),
}
if len(sys.argv) != 2 or sys.argv[1] not in BREAKS:
    sys.exit("usage: breaks.py <" + "|".join(BREAKS) + ">")
name = sys.argv[1]
path, old, new = BREAKS[name]
src = open(path, "rb").read()
old, new = (t.encode().replace(b"\n", b"\r\n" if b"\r\n" in src else b"\n") for t in (old, new))
assert src.count(old) == 1, (name, src.count(old))
os.makedirs(OUT, exist_ok=True)
open(path, "wb").write(src.replace(old, new))
command = ["cargo", "test", "--locked", "-p", "phonedriver", "--test", "all", "secret_property::"]
try:
    subprocess.run(command + ["--no-run"], capture_output=True)
    code, out = limit.run(command, f"{OUT}/break-{name}.txt")
finally:
    open(path, "wb").write(src)
status = limit.report(name, code, out)
for line in out.splitlines():
    if line.startswith(("test ", "step ", "the ", "F")) or "error[" in line or "error:" in line:
        print("   ", line[:300])
sys.exit(status)
