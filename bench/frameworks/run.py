"""Every core verb against the React Native and Flutter testbeds, counted in each app's own log.

Run on the machine the device is attached to, with the app already installed:
  python run.py --phonedriver PATH/phonedriver --device android:emulator-5554 --app rn --out DIR [--only taps,form]

Each check clears the app's log, drives the app through the phonedriver CLI and counts the app's PUTB lines.
DIR gets one JSON line per row (rows.jsonl), every reply (replies.log), a snapshot, a screenshot and a raw-tree
fixture of each screen, and results.md.
"""
import argparse
import json
import os
import re
import subprocess
import sys
import time

APPS = {
    "rn": {
        "package": "dev.phonedriver.testbed.rn",
        "tabs": ["Taps", "Form", "List", "Sheet", "Deep", "Web"],
        "taps": [("b1", "PRIMARY"), ("b2", "Opacity"), ("b3", "Highlight"), ("b4", "Ripple"),
                 ("b5", "Quiet"), ("icon_star", None)],
        "slider": "Volume",
        "dropdown": ("Fruit", "Banana", "banana"),
        "date": None,
    },
    "flutter": {
        "package": "dev.phonedriver.testbed.flutter",
        "tabs": ["Taps", "Form", "List", "Sheet", "Deep"],
        "taps": [("b1", "Elevated"), ("b2", "Filled"), ("b3", "Outlined"), ("b4", "Plain"),
                 ("b5", "Quiet"), ("icon_star", None)],
        "slider": "Volume",
        "dropdown": ("Apple", "Banana", "banana"),
        "date": ("Date", "2026-12-18"),
    },
}
SHEETS = [("Sheet now", "sheet_0"), ("Sheet in 300 ms", "sheet_300"), ("Sheet in 600 ms", "sheet_600"),
          ("Sheet in 1000 ms", "sheet_1000"), ("Quiet sheet", "sheet_quiet")]
REF = re.compile(r"^\s*(@e\d+) (.*)$")


class Run:
    def __init__(self, a):
        self.pd = a.phonedriver
        self.device = a.device
        self.serial = a.device.split(":", 1)[-1]
        self.app = APPS[a.app]
        self.name = a.app
        self.n = a.n
        self.replays = a.replays
        self.out = a.out
        os.makedirs(os.path.join(self.out, "screens"), exist_ok=True)
        self.replies = open(os.path.join(self.out, "replies.log"), "a", encoding="utf-8")
        self.rows = open(os.path.join(self.out, "rows.jsonl"), "a", encoding="utf-8")
        self.tab_taps = []
        self.launches = []

    def pd_call(self, *args, env=None, stdin=None):
        started = time.perf_counter()
        p = subprocess.run([self.pd, "--device", self.device, *args], capture_output=True, text=True,
                           encoding="utf-8", errors="replace", env=env, input=stdin)
        ms = round((time.perf_counter() - started) * 1000)
        reply = (p.stdout + p.stderr).strip()
        self.replies.write(f"$ phonedriver {' '.join(args)}  [{ms} ms, exit {p.returncode}]\n{reply}\n\n")
        self.replies.flush()
        return p.returncode, reply

    def adb(self, *args):
        return subprocess.run(["adb", "-s", self.serial, *args], capture_output=True, text=True,
                              encoding="utf-8", errors="replace").stdout

    def clear_log(self):
        self.adb("logcat", "-c")

    def events(self):
        out = []
        for line in self.adb("logcat", "-d", "-s", "PUTB:I").splitlines():
            i = line.find("{")
            if i >= 0:
                try:
                    out.append(json.loads(line[i:]))
                except ValueError:
                    pass
        return out

    def row(self, check, passed, total, note="", failures=()):
        r = {"app": self.name, "check": check, "passed": passed, "total": total, "note": note,
             "failures": list(failures)[:3]}
        self.rows.write(json.dumps(r, ensure_ascii=False) + "\n")
        self.rows.flush()
        print(f"{self.name:8} {check:40} {passed}/{total} {note}", flush=True)

    def launch(self):
        _, reply = self.pd_call("--expect", "alerts:deny", "launch", self.app["package"], "--restart")
        self.launches.append("no element list" not in reply)
        time.sleep(1.5)

    def tab(self, name, force=False):
        if name != "Taps" or force:
            rc, reply = self.pd_call("tap", name)
            self.tab_taps.append(rc == 0)
            if rc != 0:
                i = self.app["tabs"].index(name)
                self.pd_call("tap", f"{name} · Tab {i + 1} of {len(self.app['tabs'])}")
        time.sleep(0.5)

    def snapshot(self):
        _, text = self.pd_call("snapshot")
        return text

    def ref_of(self, text, pred):
        for line in text.splitlines():
            m = REF.match(line)
            if m and pred(m.group(2)):
                return m.group(1)
        return None

    def screens(self):
        for t in self.app["tabs"]:
            self.launch()
            self.tab(t)
            if t == "Web":
                time.sleep(2)
            text = self.snapshot()
            slug = f"{self.name}_{t.lower()}"
            with open(os.path.join(self.out, "screens", f"{slug}.txt"), "w", encoding="utf-8") as f:
                f.write(text + "\n")
            self.pd_call("screenshot", os.path.join(self.out, "screens", f"{slug}.png"))
            self.pd_call("snapshot", "--save-fixture", slug, "--fixture-dir", os.path.join(self.out, "fixtures"))
            lines = [l for l in text.splitlines() if REF.match(l)]
            self.row(f"snapshot {t}", 1, 1, f"{len(lines)} elements, {len(text)} chars")

    def taps(self):
        n = self.n
        self.launch()
        snap = self.snapshot()
        for ident, label in self.app["taps"]:
            for how in ("text", "ref", "id"):
                if how == "text" and label is None:
                    self.row(f"tap {ident} by text", 0, 0, "no text to aim at")
                    continue
                if how == "text":
                    target = label
                elif how == "id":
                    target = f"#{ident}"
                else:
                    target = self.ref_of(snap, (lambda s, l=label, i=ident:
                                                (f'"{l}"' in s) if l else (f"#{i}" in s or s == "button")))
                    if target is None:
                        self.row(f"tap {ident} by ref", 0, n, "no line for it in the snapshot")
                        continue
                self.clear_log()
                fails = []
                for _ in range(n):
                    rc, reply = self.pd_call("tap", target)
                    if rc != 0:
                        fails.append(reply.splitlines()[0] if reply else f"exit {rc}")
                time.sleep(0.5)
                got = sum(1 for e in self.events() if e.get("ev") == "tap" and e.get("id") == ident)
                self.row(f"tap {ident} by {how}", got, n, f"target {target}", fails)
        _, did = self.pd_call("tap", "Quiet")
        _, nothing = self.pd_call("tap", "Nothing here changes when you tap.")
        self.row("quiet: reply after a tap that logged", 1, 1, did.splitlines()[0] if did else "")
        self.row("quiet: reply after a tap that did nothing", 1, 1, nothing.splitlines()[0] if nothing else "")

    def form(self):
        a = self.app
        self.launch()
        self.tab("Form")
        self.clear_log()
        rc, reply = self.pd_call("type", "Ada", "--into", "Name")
        ok = any(e.get("ev") == "text" and e.get("field") == "name" and e.get("value") == "Ada" for e in self.events())
        self.row("type --into Name", int(ok and rc == 0), 1, reply.splitlines()[0] if reply else "")
        self.clear_log()
        rc, reply = self.pd_call("type", " Lovelace", "--append")
        ok = any(e.get("value") == "Ada Lovelace" for e in self.events())
        self.row("type (focused, --append)", int(ok and rc == 0), 1, reply.splitlines()[0] if reply else "")
        self.clear_log()
        env = dict(os.environ, PHONEDRIVER_SECRET="hunter22")
        rc, reply = self.pd_call("type", "--secret", "--into", "Password", env=env)
        ok = any(e.get("field") == "password" and e.get("len") == 8 for e in self.events())
        leaked = "hunter22" in reply
        self.row("type --secret --into Password", int(ok and rc == 0 and not leaked), 1,
                 (reply.splitlines()[0] if reply else "") + (" LEAKED" if leaked else ""))
        self.clear_log()
        rc, reply = self.pd_call("press", "hide-keyboard")
        ok = any(e.get("ev") == "keyboard" and e.get("shown") is False for e in self.events())
        self.row("press hide-keyboard", int(ok and rc == 0), 1, reply.splitlines()[0] if reply else "")
        self.launch()
        self.tab("Form")
        self.clear_log()
        self.set_check("set every field in one call, by name", self.form_fields(), env)
        self.launch()
        self.tab("Form")
        snap = self.snapshot()
        by_role = [("textbox", "Grace"), ("switch", "on"), ("checkbox", "on"), ("slider", "70%"),
                   ("Apple", a["dropdown"][1])]
        if a["date"]:
            by_role.append(("Date", a["date"][1]))
        refs = []
        for role, value in by_role:
            ref = self.ref_of(snap, lambda l, r=role: l.startswith(r + " ") or l == r or f'"{r}"' in l)
            if ref:
                refs.append(f"{ref}={value}")
        password = self.ref_of(snap, lambda l: l.startswith("password"))
        self.set_check("set every field in one call, by ref", refs, env, password or "Password")
        self.clear_log()
        self.pd_call("tap", "Name")
        time.sleep(0.5)
        rc1, r1 = self.pd_call("press", "back")
        rc2, r2 = self.pd_call("press", "back")
        ev = self.events()
        kb = any(e.get("ev") == "keyboard" and e.get("shown") is False for e in ev)
        back = any(e.get("ev") == "tab" and e.get("name") == "taps" for e in ev)
        self.row("press back (keyboard, then screen)", int(kb) + int(back), 2,
                 f"{r1.splitlines()[0] if r1 else ''} | {r2.splitlines()[0] if r2 else ''}")

    def set_check(self, check, fields, env, secret="Password"):
        a = self.app
        self.clear_log()
        rc, reply = self.pd_call("set", *fields, "--secret", secret, env=env)
        ev = self.events()
        want = {
            "Name": any(e.get("field") == "name" and e.get("value") == "Grace" for e in ev),
            "Notifications": any(e.get("id") == "notify" and e.get("on") is True for e in ev),
            "Accept terms": any(e.get("id") == "terms" and e.get("on") is True for e in ev),
            "slider": any(e.get("ev") == "slider" and round(float(e.get("value", -1))) == 7 for e in ev),
            "dropdown": any(e.get("ev") == "picked" and e.get("value") == a["dropdown"][2] for e in ev),
            "Password": any(e.get("field") == "password" and e.get("len") == 8 for e in ev),
        }
        if a["date"]:
            want["date"] = any(e.get("ev") == "date" and e.get("value") == a["date"][1] for e in ev)
        self.row(check, sum(want.values()), len(want),
                 f"exit {rc}; fields {fields}; missing: {[k for k, v in want.items() if not v]}",
                 [l for l in reply.splitlines()[:12]])
        return rc == 0 and all(want.values())

    def form_fields(self):
        a = self.app
        fields = ["Name=Grace", "Notifications=on", "Accept terms=on", f"{a['slider']}=70%",
                  f"{a['dropdown'][0]}={a['dropdown'][1]}"]
        if a["date"]:
            fields.append(f"{a['date'][0]}={a['date'][1]}")
        return fields

    def launchn(self):
        drew = said = 0
        for k in range(self.n):
            _, reply = self.pd_call("launch", self.app["package"], "--restart")
            listed = [l for l in reply.splitlines() if REF.match(l)]
            first = bool(listed) and any(t in reply for t in self.app["tabs"])
            line = "has not drawn its first screen" in reply
            drew += first
            said += line and not first
            if not first and not line:
                self.row(f"launch {k + 1}", 0, 1, reply.splitlines()[0] if reply else "", reply.splitlines()[:8])
        self.row("cold launch: first screen in the reply, or the not-drawn line", drew + said, self.n,
                 f"{drew} first screen, {said} said not drawn")

    def setn(self):
        env = dict(os.environ, PHONEDRIVER_SECRET="hunter22")
        whole = 0
        for k in range(self.n):
            self.launch()
            self.tab("Form")
            whole += self.set_check(f"set by name, run {k + 1}", self.form_fields(), env)
        self.row("set every field by name in one call", whole, self.n)

    def list_(self):
        self.launch()
        self.tab("List")
        self.clear_log()
        rc, reply = self.pd_call("scroll", "down")
        ok = any(e.get("ev") == "scroll" for e in self.events())
        self.row("scroll down", int(ok and rc == 0), 1, reply.splitlines()[0] if reply else "")
        self.launch()
        self.tab("List")
        self.clear_log()
        rc, reply = self.pd_call("scroll", "down", "--until", "Row 150 Kestrel")
        ev = [e for e in self.events() if e.get("ev") == "scroll"]
        seen = any(e.get("first", 999) <= 150 <= e.get("last", -1) for e in ev)
        self.row("scroll --until Row 150", int(seen and rc == 0), 1,
                 f"{reply.splitlines()[0] if reply else ''}; {len(ev)} scroll ends, last {ev[-1] if ev else None}")
        snap = self.snapshot()
        lines = snap.splitlines()
        target = None
        for i, l in enumerate(lines):
            if "Row 150 Kestrel" in l:
                for l2 in lines[i:i + 4]:
                    m = REF.match(l2)
                    if m and '"Open"' in m.group(2):
                        target = m.group(1)
                        break
                break
        self.clear_log()
        if target:
            rc, reply = self.pd_call("tap", target)
            ok = any(e.get("ev") == "row" and e.get("n") == 150 and e.get("part") == "open" for e in self.events())
            self.row("tap row 150's Open by its row's ref", int(ok), 1, f"{target}: {reply.splitlines()[0] if reply else ''}")
        else:
            self.row("tap row 150's Open by its row's ref", 0, 1, "no Open line beside Row 150 Kestrel")
        self.launch()
        self.tab("List")
        self.clear_log()
        rc, reply = self.pd_call("tap", "Row 150 Kestrel")
        ok = any(e.get("ev") == "row" and e.get("n") == 150 for e in self.events())
        self.row("tap Row 150 text from the top", int(ok and rc == 0), 1, reply.splitlines()[0] if reply else "",
                 reply.splitlines()[:4])

    def sheets(self):
        self.launch()
        self.tab("Sheet")
        for label, ident in SHEETS:
            held = logged = 0
            fails = []
            for _ in range(self.n // 2 or 1):
                self.clear_log()
                rc, reply = self.pd_call("tap", label)
                if "Close sheet" in reply or "Sheet from" in reply:
                    held += 1
                else:
                    fails.append(" / ".join(reply.splitlines()[:3]))
                time.sleep(1.2)
                if any(e.get("ev") == "sheet" and e.get("from") == ident and e.get("shown") for e in self.events()):
                    logged += 1
                self.pd_call("tap", "Close sheet")
                time.sleep(0.6)
            total = self.n // 2 or 1
            self.row(f"sheet {ident}: reply holds the sheet", held, total, f"app logged it shown {logged} of {total}",
                     fails)
        self.clear_log()
        rc, reply = self.pd_call("tap", "Open dialog")
        read = "Rename file?" in reply
        rc2, reply2 = self.pd_call("tap", "Cancel")
        ans = any(e.get("ev") == "dialog" and e.get("button") == "Cancel" for e in self.events())
        self.clear_log()
        self.pd_call("tap", "Open dialog")
        rc3, reply3 = self.pd_call("press", "back")
        dis = any(e.get("ev") == "dialog" and e.get("button") == "dismissed" for e in self.events())
        self.row("dialog: read, answered, dismissed with back", int(read) + int(ans) + int(dis), 3,
                 f"read {read}, Cancel {ans}, back {dis}", [reply[:300], reply2[:200], reply3[:200]])

    def deep(self):
        self.launch()
        self.tab("Deep")
        snap = self.snapshot()
        listed = "Deep button" in snap
        self.clear_log()
        rc, reply = self.pd_call("tap", "Deep button")
        ok = any(e.get("ev") == "tap" and e.get("id") == "deep_button" for e in self.events())
        self.row("deep: button listed, tap by text", int(listed) + int(ok), 2,
                 f"listed {listed}, tapped {ok}: {reply.splitlines()[0] if reply else ''}")

    def flows(self):
        steps = os.path.join(self.out, f"{self.name}-flow.steps")
        self.launch()
        self.pd_call("save", os.path.join(self.out, "throwaway.steps"))
        self.pd_call("launch", self.app["package"], "--restart")
        time.sleep(1.5)
        self.tab("Form")
        self.pd_call("type", "Ada", "--into", "Name")
        self.pd_call("tap", "#notify")
        self.pd_call("press", "hide-keyboard")
        self.tab("Taps", force=True)
        self.pd_call("tap", "#b1")
        rc, reply = self.pd_call("save", steps)
        self.row("save a five-step flow", int(rc == 0), 1, reply.splitlines()[0] if reply else "",
                 reply.splitlines()[:10])
        good = 0
        fails = []
        for _ in range(self.replays):
            self.clear_log()
            rc, reply = self.pd_call("replay", steps)
            ev = self.events()
            ok = (rc == 0 and any(e.get("value") == "Ada" for e in ev)
                  and any(e.get("id") == "notify" for e in ev) and any(e.get("id") == "b1" for e in ev))
            good += int(ok)
            if not ok:
                fails.append(" / ".join(reply.splitlines()[:3]))
        self.row("replay the flow", good, self.replays, "", fails)
        self.launch()
        self.tab("Sheet")
        self.pd_call("--no-settle", "tap", "Sheet in 1000 ms")
        rc, reply = self.pd_call("wait", "Close sheet")
        self.row("wait for a text", int(rc == 0), 1, reply.splitlines()[0] if reply else "")
        self.pd_call("tap", "Close sheet")
        self.launch()
        rc, reply = self.pd_call("screenshot", "--unlabeled")
        self.row("screenshot --unlabeled", int(rc == 0), 1, " / ".join(reply.splitlines()[:2]))
        rc, reply = self.pd_call("screenshot", "--marks", os.path.join(self.out, "screens", f"{self.name}_marks.png"))
        self.row("screenshot --marks", int(rc == 0), 1, " / ".join(reply.splitlines()[:2]))

    def web(self):
        if "Web" not in self.app["tabs"]:
            return
        self.launch()
        self.tab("Web")
        time.sleep(2)
        snap = self.snapshot()
        listed = "Read the terms" in snap and ("Email" in snap)
        self.clear_log()
        rc, r1 = self.pd_call("tap", "Read the terms")
        link = any(e.get("ev") == "web_link" for e in self.events())
        self.clear_log()
        rc2, r2 = self.pd_call("type", "ada@example.com", "--into", "Email")
        field = any(e.get("ev") == "web_text" and e.get("value") == "ada@example.com" for e in self.events())
        self.row("web: link and field read and driven", int(listed) + int(link) + int(field), 3,
                 f"listed {listed}, link {link}, field {field}", [r1[:200], r2[:200]])


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--phonedriver", required=True)
    p.add_argument("--device", required=True)
    p.add_argument("--app", choices=sorted(APPS), required=True)
    p.add_argument("--out", required=True)
    p.add_argument("--n", type=int, default=20)
    p.add_argument("--replays", type=int, default=3)
    p.add_argument("--only", default="screens,taps,form,list,sheets,deep,flows,web")
    a = p.parse_args()
    r = Run(a)
    for name in a.only.split(","):
        getattr(r, {"list": "list_"}.get(name, name))()
    if r.tab_taps:
        r.row("tap a tab by its name", sum(r.tab_taps), len(r.tab_taps))
    if r.launches:
        r.row("launch reply holds the first screen", sum(r.launches), len(r.launches))
    r.pd_call("release")


if __name__ == "__main__":
    sys.exit(main())
