import base64
import json
import os
import sys
import time
from pathlib import Path

ERRORS = json.loads((Path(__file__).parent / ".." / ".." / "sdk" / "errors.json").read_text(encoding="utf-8"))["errors"]
LOG = os.environ.get("FAKE_LOG")
SCREEN = ["app Testbed · keyboard hidden", '@e1 button "Sign in"', '@e2 textbox "Email"', '@e3 switch "Dark theme" off']


def text(t):
    return {"content": [{"type": "text", "text": t}]}


def refusal(name, extra=None):
    e = next(x for x in ERRORS if x["name"] == name)
    message, hint, screen = f"{name} message", f"{name} hint", f"screen of {name}"
    return {
        "isError": name != "needs_approval",
        "content": [{"type": "text", "text": f"{message}\nhint: {hint}\nscreen now, against what you last saw:\n{screen}"}],
        "_meta": {"phonedriver": {"code": e["code"], "name": name, "message": message, "hint": hint, "screen": screen, "data": extra or {}}},
    }


def call(tool, args):
    forced = next((v for v in args.values() if isinstance(v, str) and v.startswith("refuse:")), None)
    if forced:
        return refusal(forced[7:])
    if tool == "snapshot":
        lines = [l for l in SCREEN if str(args["find"]).lower() in l.lower()] if args.get("find") else SCREEN
        return text("\n".join(lines))
    if tool == "batch":
        step = args["steps"][0]
        if step["tool"] == "assert":
            if step.get("text") == "Receipt":
                seen = {"kind": step["that"], "expected": '"Receipt" on the screen', "actual": '"Cart"', "waited_ms": 5000, "step": 1}
                return refusal("assert_failed", seen)
            return text(f"ok 1 step\n1. asserted {step['that']}")
        if step["tool"] == "check":
            if "equals" in step and step["equals"] != "€24.99":
                return refusal("not_as_expected", {"what": step["target"], "shows": "€24.99", "expected": step["equals"]})
            return text(f'1. "{step["target"]}" = "€24.99"' + (f' · {step["as"]}' if "as" in step else ""))
    if tool == "screenshot":
        png = base64.b64encode(b"not really a png").decode()
        return {"content": [{"type": "image", "data": png, "mimeType": "image/png"}, {"type": "text", "text": "360x800 at scale 1"}]}
    if tool == "devices" and args.get("release"):
        return text("released")
    shown = dict(args)
    if shown.get("secret"):
        shown["text"] = "•••"
    if shown.get("fields"):
        shown["fields"] = [{**f, "value": "•••"} if f.get("secret") else f for f in shown["fields"]]
    return text(f"ok {tool} {json.dumps(shown, ensure_ascii=False)}")


def main():
    sys.stdin.reconfigure(encoding="utf-8")
    sys.stdout.reconfigure(encoding="utf-8")
    for line in sys.stdin:
        m = json.loads(line)
        if LOG:
            with open(LOG, "a", encoding="utf-8") as f:
                f.write(line)
        if m.get("method") == "initialize":
            time.sleep(int(os.environ.get("FAKE_START_MS", "0")) / 1000)
            if os.environ.get("FAKE_INIT_ERROR"):
                sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": m["id"], "error": {"code": -32603, "message": "not today"}}) + "\n")
                sys.stdout.flush()
                time.sleep(60)
            result = {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "fake", "version": "0"}}
        elif m.get("method") == "tools/call":
            if m["params"]["name"] == "die":
                sys.exit(3)
            if m["params"]["name"] == "hang":
                continue
            if m["params"]["name"] == "answer_then_die":
                sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": text("last words")}) + "\n")
                sys.stdout.flush()
                sys.exit(3)
            result = call(m["params"]["name"], m["params"].get("arguments") or {})
        else:
            continue
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": result}, ensure_ascii=False) + "\n")
        sys.stdout.flush()


main()
