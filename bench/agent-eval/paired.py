#!/usr/bin/env python3
"""Usage: paired.py --baseline <abs binary> --candidate <abs binary> --out <dir>
                  [--harness phonedriver] [--serial SERIAL] [--seed 20261221] [--timeout 7200] [--run]

       paired.py --baseline ... --candidate ... --out <dir> --finish

The opt-in producer for the 0.2.5 release gate (plan final gate step 5, design release thresholds): ten pairs of one
full `run-pass.sh` pass each, baseline and candidate in a balanced order drawn once from `--seed`, so a machine that
warms up, drifts or slows cannot favour one build. A pair is one baseline pass and one candidate pass with the same
harness, the same environment and the same device; only `PHONEDRIVER_BIN` differs, and each side is an absolute path
to its own build.

Nothing runs unless `--run` is given. The default prints the plan, the pair order, both build fingerprints, the exact
commands and the manifest a real run would write, and starts nothing. `--out` must not exist yet, and no pass is ever
written where one lives: `run-pass.sh` keeps every row, stderr, transcript and pass file where it wrote it.

The manifest is the claim list: build fingerprints, the randomized order, harness, serial, the environment keys that
bear on a pass, and the two label lists both consumers read. It holds no secret: the environment is copied through an
allowlist, and a run refuses to start while `ANTHROPIC_API_KEY` is set, as `run-pass.sh` does.

Index i of the baseline list is pair i of the candidate list. That is a matched trial, not a matched fixture seed:
`run-pass.sh` seeds neither the device nor the fixtures, so no seed is set, recorded or claimed. Both sides are whole
builds, so a timing change cannot be attributed to one optimization inside either one.

After the ten pairs `summarize.py` labels both sides and `compare.py --paired-timing` decides. A pass that is short,
duplicated, of another harness or absent stops the run and prints one reason, and no partial table is printed. A
failed check, a nonzero child exit or a missing precise clock is kept as evidence and left for the gate to reject.

`--timeout` bounds one call to `run-pass.sh`, which has no watchdog of its own. Each pass starts in a process group of
its own, and a timeout or an interruption of this producer stops that group: SIGTERM to the pass and every descendant
it started, a bounded grace, then SIGKILL, then reap. No other group is ever signalled, so nothing of yours on the
machine is touched. A timed-out or interrupted pass stops the run with whatever rows it wrote left where they are.
"""

import hashlib
import json
import os
import random
import shlex
import signal
import subprocess
import sys
import threading
import time
from datetime import datetime, timezone

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "jobs"))
import compare

HERE = os.path.dirname(os.path.abspath(__file__))
JOBS = os.path.join(HERE, "jobs")

MATCHED = compare.MATCHED
TASKS = tuple(compare.CAPS_S)
SEED = 20261221
HARNESS = "phonedriver"
DEFAULT_SERIAL = "emulator-5558"
TIMEOUT = 7200
GRACE = 10
POLL = 0.05
ENV_KEYS = ("SERIAL", "PHONEDRIVER_BENCH", "ADB_SERVER_SOCKET", "AVD_NAME", "MAX_LOAD", "MOBILE_MCP_VERSION", "ALLOW_ADB", "CORE_SHELL")
CLOSING = (
    "Producer claims: index i on one side is trial i on the other, a matched trial and not a matched fixture seed "
    "(run-pass.sh seeds neither device nor fixtures, so none was set, recorded or claimed); and the two arms are whole "
    "builds, so no timing change is attributed to one optimization inside either."
)


class Stopped(Exception):
    """This run cannot answer the gate, so it stops and prints why."""


class Interrupted(BaseException):
    """This producer was asked to stop, so the pass it owns is stopped first and the run fails closed."""


def sides(seed=SEED):
    """The ten pair orders: five baseline first, five candidate first, shuffled from one seed."""
    order = ["baseline"] * (MATCHED // 2) + ["candidate"] * (MATCHED // 2)
    random.Random(seed).shuffle(order)
    return order


def label(pair, side):
    return f"p{pair:02d}-{'base' if side == 'baseline' else 'cand'}"


def other(side):
    return "candidate" if side == "baseline" else "baseline"


def stamp():
    return datetime.now(timezone.utc).isoformat(timespec="seconds")


def fingerprint(path):
    """What a build is by content: its sha256 and size, read without starting it."""
    try:
        digest = hashlib.sha256()
        with open(path, "rb") as handle:
            for block in iter(lambda: handle.read(1 << 20), b""):
                digest.update(block)
        return {"path": path, "sha256": digest.hexdigest(), "bytes": os.path.getsize(path)}
    except OSError:
        return {"path": path, "sha256": None, "bytes": None}


def environment(env):
    """The environment keys a pass reads, by allowlist: no key, token or password can reach the manifest."""
    return {key: env[key] for key in ENV_KEYS if key in env}


def plan(baseline, candidate, out, harness=HARNESS, serial=None, seed=SEED, env=None):
    for path in (baseline, candidate):
        if not os.path.isabs(path):
            raise Stopped(f"{path} is not an absolute path to a build")
    serial = serial or (env or os.environ).get("SERIAL") or DEFAULT_SERIAL
    order = sides(seed)
    trials = []
    for pair, first in enumerate(order, start=1):
        for side in (first, other(first)):
            trials.append(
                {
                    "pair": pair,
                    "side": side,
                    "label": label(pair, side),
                    "binary": baseline if side == "baseline" else candidate,
                    "dir": os.path.join(out, label(pair, side)),
                }
            )
    return {
        "baseline": baseline,
        "candidate": candidate,
        "out": out,
        "harness": harness,
        "serial": serial,
        "seed": seed,
        "order": order,
        "trials": trials,
        "environment": environment(env if env is not None else os.environ),
    }


def labels(p):
    return {side: [t["label"] for t in p["trials"] if t["side"] == side] for side in ("baseline", "candidate")}


def summarize_argv(p):
    return [sys.executable, os.path.join(JOBS, "summarize.py")] + [f"{t['label']}={t['dir']}" for t in p["trials"]]


def compare_argv(p):
    named = labels(p)
    return [
        sys.executable,
        os.path.join(JOBS, "compare.py"),
        os.path.join(p["out"], "jobs.json"),
        "--paired-timing",
        "--baseline",
        ",".join(named["baseline"]),
        "--candidate",
        ",".join(named["candidate"]),
        "--harness",
        p["harness"],
    ]


def manifest(p):
    return {
        "schema": 1,
        "updated_utc": stamp(),
        "harness": p["harness"],
        "device": {"serial": p["serial"], "note": "one device for every pass; run-pass.sh refuses a silent, loaded or unfocused one"},
        "environment": p["environment"],
        "pairs": MATCHED,
        "arms": {"baseline": fingerprint(p["baseline"]), "candidate": fingerprint(p["candidate"])},
        "distinct_builds": p["baseline"] != p["candidate"],
        "order": [{"pair": i, "sequence": [label(i, first), label(i, other(first))]} for i, first in enumerate(p["order"], start=1)],
        "labels": labels(p),
        "pairing": {"unit": "matched trial by index", "seed_control": "none", "note": "run-pass.sh seeds neither the device nor the fixtures, so no seed was set, recorded or claimed"},
        "attribution": {"arms": 2, "per_optimization": False, "note": "two whole builds: no optimization inside either is disabled, so no timing change is attributed to one of them"},
        "trials": [
            {"pair": t["pair"], "side": t["side"], "label": t["label"], "dir": t["dir"], "binary": t["binary"], "exit": t.get("exit"), "rows": t.get("rows"), "failed": t.get("failed", []), "outcome": t.get("outcome")}
            for t in p["trials"]
        ],
        "summarize": summarize_argv(p),
        "compare": compare_argv(p),
        "status": p.get("status", "planned"),
        "stopped": p.get("stopped"),
    }


def write(p, status, stopped=None):
    p["status"], p["stopped"] = status, stopped
    path = os.path.join(p["out"], "manifest.json")
    temporary = f"{path}.{os.getpid()}.tmp"
    with open(temporary, "w") as handle:
        json.dump(manifest(p), handle, indent=1, sort_keys=True)
        handle.write("\n")
    os.replace(temporary, path)


def plan_text(p):
    m = manifest(p)
    base, cand = m["arms"]["baseline"], m["arms"]["candidate"]
    lines = [
        f"dry run: nothing started. {MATCHED} pairs, {len(p['trials'])} passes of {len(TASKS)} jobs, harness {p['harness']}, device {p['serial']}",
        f"baseline  {base['sha256'] or 'absent':<64}  {p['baseline']}",
        f"candidate {cand['sha256'] or 'absent':<64}  {p['candidate']}",
    ]
    if not m["distinct_builds"]:
        lines.append("both sides name one binary: this is an A/A run and cannot show a speedup")
    lines.append(f"order from seed {p['seed']}, one pair at a time:")
    for i, first in enumerate(p["order"], start=1):
        lines.append(f"  pair {i}: {label(i, first)}, then {label(i, other(first))}")
    lines += [
        f"baseline labels  {','.join(m['labels']['baseline'])}",
        f"candidate labels {','.join(m['labels']['candidate'])}",
        f"out {p['out']} (must not exist yet), manifest {os.path.join(p['out'], 'manifest.json')}",
    ]
    if os.path.exists(p["out"]):
        lines.append(f"{p['out']} exists: `--run` will refuse it and no pass is written where one lives")
    lines += [
        "each pass: " + shlex.join([os.path.join(HERE, "run-pass.sh"), p["harness"]]) + " <pass dir>, with PHONEDRIVER_BIN set to that side's binary",
        "then:     " + shlex.join(summarize_argv(p)) + " > " + os.path.join(p["out"], "jobs.json"),
        "then:     " + shlex.join(compare_argv(p)),
        f"`--run` runs the ten pairs and finishes; `--finish` labels and compares passes already on disk. {CLOSING}",
    ]
    return "\n".join(lines)


def rows(directory):
    try:
        with open(os.path.join(directory, "results.jsonl")) as handle:
            return [json.loads(line) for line in handle if line.strip()]
    except OSError:
        return None


def faults(pass_rows, harness):
    """What makes a pass unusable rather than merely failed: no whole set of nine jobs, of this harness, once each."""
    if pass_rows is None:
        return ["no results.jsonl"]
    seen = [r.get("task") for r in pass_rows]
    out = [f"{task} appears {seen.count(task)} times" for task in dict.fromkeys(seen) if seen.count(task) > 1]
    out += [f"{task} is missing" for task in TASKS if task not in seen]
    out += [f"{task} is not one of the nine jobs" for task in dict.fromkeys(seen) if task not in TASKS]
    out += [f"{r.get('task')} is a {r.get('harness')} row" for r in pass_rows if r.get("harness") != harness]
    return out


def failed(pass_rows):
    """A completed pass that a row's own verdict spoils: kept, reported, and left for the gate to reject."""
    out = []
    for r in pass_rows:
        if not r.get("success"):
            out.append(f"{r.get('task')} did not pass its check")
        elif r.get("child_exit") != 0:
            out.append(f"{r.get('task')} exited {r.get('child_exit')}")
        elif r.get("child_ns") is None:
            out.append(f"{r.get('task')} has no precise child clock")
    return out


def preflight(p):
    if os.path.exists(p["out"]):
        raise Stopped(f"{p['out']} exists: a paired run writes only into a new directory")


def ours(pgid, signum):
    """Signal one process group, always the one a pass of ours leads, never the one this producer is in."""
    try:
        os.killpg(pgid, signum)
        return True
    except (ProcessLookupError, PermissionError):
        return False


def gone(pgid):
    return not ours(pgid, 0)


def settle(process, pgid, grace):
    """Wait out `grace` for the pass and everything it left: True once its leader is reaped and its group is empty."""
    deadline = time.monotonic() + grace
    while True:
        if process.poll() is not None and gone(pgid):
            return True
        if time.monotonic() >= deadline:
            return False
        time.sleep(POLL)


def stop(process, grace=GRACE):
    """Stop one pass and every descendant it started: SIGTERM to its own group, a bounded grace, then SIGKILL, then reap.

    `start_new_session` makes the pass a session and group leader, so its pid is the group's id and no process it did
    not start can be in it. Descendants inherit that group, which is why a timeout reaches the agents `run-pass.sh`
    left running rather than only the shell that started them.
    """
    pgid = process.pid
    ours(pgid, signal.SIGTERM)
    if settle(process, pgid, grace):
        return
    ours(pgid, signal.SIGKILL)
    settle(process, pgid, grace)


def interruptible():
    """Turn this producer's own SIGINT and SIGTERM into an exception, so its pass is stopped before the producer dies."""
    if os.name != "posix" or threading.current_thread() is not threading.main_thread():
        return lambda: None
    previous = {}

    def ask(signum, frame):
        for again, handler in previous.items():
            signal.signal(again, handler)
        raise Interrupted(f"stopped by signal {signum}")

    for signum in (signal.SIGINT, signal.SIGTERM):
        previous[signum] = signal.signal(signum, ask)

    def restore():
        for signum, handler in previous.items():
            signal.signal(signum, handler)

    return restore


def spawn(argv, env, timeout, grace=GRACE):
    """One pass, in a process group of its own: a timeout or an interruption stops that group, and nothing else."""
    if os.name != "posix":
        return subprocess.run(argv, env=env, timeout=timeout).returncode
    process = subprocess.Popen(argv, env=env, start_new_session=True)
    restore = interruptible()
    try:
        return process.wait(timeout=timeout)
    except subprocess.TimeoutExpired:
        stop(process, grace)
        raise subprocess.TimeoutExpired(argv, timeout)
    except BaseException:
        stop(process, grace)
        raise
    finally:
        restore()


def live(p, env, timeout=TIMEOUT, execute_pass=None):
    """Run the ten pairs in their drawn order; `execute_pass(argv, env, timeout)` starts one pass."""
    if env.get("ANTHROPIC_API_KEY"):
        raise Stopped("ANTHROPIC_API_KEY is set: run-pass.sh refuses to start a pass with it")
    preflight(p)
    for path in (p["baseline"], p["candidate"]):
        if not (os.path.isfile(path) and os.access(path, os.X_OK)):
            raise Stopped(f"{path} is not an executable build to start")
    os.makedirs(p["out"], exist_ok=False)
    write(p, "running")
    execute_pass = execute_pass or spawn
    for t in p["trials"]:
        argv = [os.path.join(HERE, "run-pass.sh"), p["harness"], t["dir"]]
        child = dict(env, PHONEDRIVER_BIN=t["binary"], SERIAL=p["serial"])
        try:
            t["exit"] = execute_pass(argv, child, timeout)
        except subprocess.TimeoutExpired:
            t["outcome"] = f"timed out after {timeout:g} s"
            write(p, "stopped", f"{t['label']} {t['outcome']}")
            raise Stopped(f"{t['label']} timed out after {timeout:g} s; whatever it wrote stays in {t['dir']}")
        except Interrupted as interrupted:
            t["outcome"] = str(interrupted)
            write(p, "stopped", f"{t['label']} {t['outcome']}")
            raise Stopped(f"{t['label']} was {interrupted} before it finished; whatever it wrote stays in {t['dir']}")
        if t["exit"] != 0:
            t["outcome"] = f"run-pass.sh exited {t['exit']}"
            write(p, "stopped", f"{t['label']} {t['outcome']}")
            raise Stopped(f"run-pass.sh exited {t['exit']} on {t['label']}; whatever it wrote stays in {t['dir']}")
        found = rows(t["dir"])
        t["rows"], t["failed"] = (len(found) if found is not None else 0), failed(found or [])
        bad = faults(found, p["harness"])
        if bad:
            t["outcome"] = "; ".join(bad)
            write(p, "stopped", f"{t['label']} is not a whole pass: {t['outcome']}")
            raise Stopped(f"{t['label']} is not a whole pass: {t['outcome']}; whatever it wrote stays in {t['dir']}")
        t["outcome"] = "whole pass"
        write(p, "running")
    write(p, "whole")


def finish(p):
    """Check every pass on disk, then label and compare them: (exit code, report text)."""
    if not os.path.isdir(p["out"]):
        raise Stopped(f"{p['out']} holds no passes to finish")
    faults_all, kept = [], []
    for t in p["trials"]:
        found = rows(t["dir"])
        t["rows"] = len(found) if found is not None else 0
        t["failed"] = failed(found or [])
        faults_all += [f"{t['label']}: {f}" for f in faults(found, p["harness"])]
        if t["failed"]:
            kept.append(f"{t['label']}: {', '.join(t['failed'])}")
    if faults_all:
        p["stopped"] = "; ".join(faults_all)
        write(p, "stopped", p["stopped"])
        raise Stopped("no pass to compare: " + "; ".join(faults_all))
    jobs_json = os.path.join(p["out"], "jobs.json")
    labelled = subprocess.run(summarize_argv(p), capture_output=True, text=True)
    if labelled.returncode != 0:
        p["stopped"] = f"summarize.py exited {labelled.returncode}"
        write(p, "stopped", p["stopped"])
        raise Stopped(f"{p['stopped']}: {labelled.stderr.strip()}")
    with open(jobs_json, "w") as handle:
        handle.write(labelled.stdout)
    decided = subprocess.run(compare_argv(p), capture_output=True, text=True)
    lines = [
        f"$ {shlex.join(summarize_argv(p))} > {jobs_json}",
        f"$ {shlex.join(compare_argv(p))}",
        "",
    ]
    lines += [f"kept as evidence: {line}" for line in kept]
    lines += [decided.stdout.rstrip(), decided.stderr.rstrip(), CLOSING]
    p["status"] = {0: "passed", 1: "missed"}.get(decided.returncode, "rejected")
    write(p, p["status"])
    return decided.returncode, "\n".join(line for line in lines if line is not None)


def option(argv, name, default=None):
    return argv[argv.index(name) + 1] if name in argv else default


def main(argv):
    if "--help" in argv or "-h" in argv:
        print(__doc__)
        return 0
    if not argv:
        print(__doc__)
        return 2
    baseline, candidate, out = option(argv, "--baseline"), option(argv, "--candidate"), option(argv, "--out")
    missing = [name for name, value in (("--baseline", baseline), ("--candidate", candidate), ("--out", out)) if not value]
    if missing:
        print(f"usage: paired.py needs {', '.join(missing)}; --help has the rest")
        return 2
    if "--run" in argv and "--finish" in argv:
        print("usage: --run and --finish are separate steps; --run finishes the pass it started")
        return 2
    try:
        p = plan(
            baseline,
            candidate,
            out,
            option(argv, "--harness", HARNESS),
            option(argv, "--serial"),
            int(option(argv, "--seed", SEED)),
            os.environ,
        )
        if "--run" in argv:
            live(p, os.environ, float(option(argv, "--timeout", TIMEOUT)))
        elif "--finish" not in argv:
            print(plan_text(p))
            return 0
        code, text = finish(p)
    except Stopped as stopped:
        print(f"stopped: {stopped}")
        return 2
    print(text)
    return code


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
